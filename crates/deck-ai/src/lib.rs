//! AI backends for the palette's "Ask AI" and the chat view.
//!
//! # Design
//!
//! A [`Provider`] answers a [`ChatRequest`] with a [`ChatHandle`]: a channel of [`ChatEvent`]s and a
//! way to cancel. Three kinds of backend stand behind it.
//!
//! - The Anthropic Messages API, over HTTP with server-sent events.
//! - Any OpenAI-compatible chat completions endpoint, the same way: OpenAI, OpenRouter, Ollama,
//!   LM Studio, llama.cpp, vLLM.
//! - Local command line tools ([`HarnessKind`]) and commands the user defines, run as child
//!   processes whose output is parsed as it streams.
//!
//! The [`Registry`] builds the providers from [`AiSettings`] and picks a default. API keys live in
//! [`Secrets`], apart from the settings. A [`ConversationStore`] keeps [`Conversation`]s.
//!
//! There is no async runtime. Every request has a worker thread that blocks on its socket or pipe
//! and sends events through an unbounded `flume` channel, so a slow reader never holds up a
//! cancellation. [`ChatHandle::cancel`] ends the event stream at once and then tears down what is
//! behind it: it shuts the socket down, which wakes the blocked read, or it kills the child together
//! with everything the child started. [`ChatHandle::wait_stopped`] waits for that, which matters when
//! the application is about to exit.
//!
//! Requests are not repeated automatically. [`AiError::is_transient`] and the wait in
//! [`AiError::RateLimited`] tell the caller whether and when to try again.
//!
//! ```no_run
//! use deck_ai::{AiSettings, ChatEvent, ChatRequest, Registry};
//! use deck_core::prelude::{Paths, SettingsStore};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let paths = Paths::resolve()?;
//! let settings = SettingsStore::open(&paths)?;
//! settings.register::<AiSettings>();
//! let registry = Registry::new(&paths, settings.get());
//! let chat = registry.chat(None, ChatRequest::ask("Why is the sky blue?"))?;
//! for event in chat.events().iter() {
//!     match event {
//!         ChatEvent::TextDelta(text) => print!("{text}"),
//!         ChatEvent::Error(error) => eprintln!("{error}"),
//!         _ => {}
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Platforms
//!
//! - **Linux**: everything was run, except the backends listed below.
//! - **macOS**: type-checked, but not linked or run on this OS yet. It shares the code for process
//!   groups and file modes with Linux. Programs are also searched where Homebrew and npm install
//!   them, because applications started from the Finder have a short `PATH`.
//! - **Windows**: type-checked, but not linked or run on this OS yet. Children live in a job object.
//!   npm's `.cmd` launchers are found through `PATHEXT` and started by the standard library, which
//!   refuses arguments it cannot quote safely for `cmd.exe`, such as line breaks; the built-in tools
//!   get none, but a user's command with `{prompt}` can. The secrets file is protected by the access
//!   list it inherits.
//!
//! # What was not run
//!
//! No API key was available, so the Anthropic, OpenAI and OpenRouter servers never gave a real
//! answer here; their streams are tested against a local server. LM Studio, llama.cpp and vLLM were
//! not run either; of the compatible servers only Ollama was. `pi` and the Gemini CLI are not
//! installed here and are implemented from their documentation. The tests marked `#[ignore]` in
//! `tests/live.rs` cover each backend for a machine that has them.
//!
//! # TLS
//!
//! rustls uses `ring`, which builds without CMake but offers no post-quantum key exchange.
//! Certificates are checked against Mozilla's list that is built in, so an HTTPS server with a
//! private certificate authority is refused.

#![warn(missing_docs)]

mod anthropic;
mod chat;
mod conversation;
mod error;
mod harness;
mod http;
mod openai;
mod registry;
mod secrets;
mod settings;
mod sse;
mod types;

pub use anthropic::DEFAULT_MODEL as ANTHROPIC_DEFAULT_MODEL;
pub use chat::{Canceller, ChatHandle, Reply};
pub use conversation::{
    Conversation, ConversationError, ConversationId, ConversationStore, ConversationSummary, Turn,
};
pub use error::{AiError, TimeoutKind};
pub use harness::{
    Detector, HarnessKind, Install, OutputFormat, ToolAccess, check_command_line,
    join_command_line, split_command_line,
};
pub use http::sends_in_clear;
pub use registry::{Provider, Readiness, Registry};
pub use secrets::{ApiKey, KeySource, Secrets, SecretsError};
pub use settings::{
    AiSettings, AnthropicConfig, BackendConfig, CommandConfig, HarnessConfig, OpenAiConfig,
    ProviderConfig, UnreadableProvider,
};
pub use types::{
    Capabilities, ChatEvent, ChatRequest, Completion, Message, ModelInfo, Role, StopReason,
    ToolActivity, ToolStatus, Usage,
};
