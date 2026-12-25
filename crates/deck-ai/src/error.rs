//! What can go wrong while talking to a backend.

use std::time::Duration;

/// Which time limit was exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TimeoutKind {
    /// The server did not accept a connection in time.
    Connect,
    /// Nothing arrived for too long.
    Idle,
    /// The whole request took too long.
    Total,
}

impl std::fmt::Display for TimeoutKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Connect => "connecting took too long",
            Self::Idle => "nothing arrived for too long",
            Self::Total => "the answer took too long",
        })
    }
}

/// An error of an AI backend.
///
/// The type is cloneable, because errors travel in [`ChatEvent::Error`](crate::ChatEvent::Error).
/// No variant ever holds an API key: keys are cut out of the messages servers send back.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AiError {
    /// No provider is configured, enabled and ready to use.
    #[error("no AI provider is ready: add an API key or install a CLI such as claude or codex")]
    NoProvider,
    /// The settings have no enabled provider with this id.
    #[error("there is no enabled AI provider named {0:?}")]
    UnknownProvider(String),
    /// The provider needs an API key and none was found.
    #[error("{provider} needs an API key: {}", key_hint(env))]
    MissingKey {
        /// The provider's name.
        provider: String,
        /// The environment variable that is looked at first. Empty if there is none.
        env: String,
    },
    /// The program of a harness is not installed.
    #[error("{program} is not installed. {hint}")]
    NotInstalled {
        /// The program that was searched for.
        program: String,
        /// How to install it.
        hint: String,
    },
    /// The request cannot be sent as it is.
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    /// The provider's settings do not work.
    #[error("the settings of {provider} are not usable: {reason}")]
    InvalidConfig {
        /// The provider's name.
        provider: String,
        /// What is wrong.
        reason: String,
    },
    /// The key would go over the network unencrypted, which the settings do not allow.
    #[error(
        "the key of {provider} was not sent: its address starts with http://, so others on the \
         network could read it"
    )]
    UnencryptedKey {
        /// The provider's name.
        provider: String,
    },
    /// The tool cannot be held to the access the settings give it, so it is not started.
    #[error("{provider} was not started. {note}")]
    NotRestrictable {
        /// The provider's name.
        provider: String,
        /// Why, and what to choose instead, see
        /// [`HarnessKind::access_note`](crate::HarnessKind::access_note).
        note: String,
    },
    /// The server answered with an error status, or reported one inside an answer.
    #[error("the server answered {status}: {message}")]
    Http {
        /// The HTTP status.
        status: u16,
        /// The API's own error type or code, such as `invalid_request_error`.
        kind: Option<String>,
        /// The API's message.
        message: String,
    },
    /// Too many requests.
    #[error("rate limited{}: {message}", retry_hint(*retry_after))]
    RateLimited {
        /// How long the server asks to wait, if it says so.
        retry_after: Option<Duration>,
        /// The API's message.
        message: String,
    },
    /// The API reported an error after the answer had started.
    #[error("the answer was cut off: {message}")]
    Stream {
        /// The API's own error type, such as `overloaded_error`.
        kind: Option<String>,
        /// The API's message.
        message: String,
    },
    /// The server could not be reached, or the connection broke.
    #[error("network error: {0}")]
    Network(String),
    /// A time limit was exceeded.
    #[error("timed out: {0}")]
    Timeout(TimeoutKind),
    /// The request was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// A harness reported an error or failed.
    #[error("{harness} failed{}: {message}", exit_hint(*exit_code))]
    Harness {
        /// The harness's name.
        harness: String,
        /// Its exit code, if it exited by itself with a failure.
        exit_code: Option<i32>,
        /// What it reported.
        message: String,
    },
    /// The backend sent something that is not understood, or stopped in the middle.
    #[error("unexpected answer: {0}")]
    Protocol(String),
    /// Something failed on this computer: a file, a thread, a child process.
    #[error("{0}")]
    Local(String),
}

impl AiError {
    /// Whether entering another API key could help.
    pub fn is_auth(&self) -> bool {
        matches!(
            self,
            Self::MissingKey { .. }
                | Self::Http {
                    status: 401 | 403,
                    ..
                }
        )
    }

    /// Whether sending the same request again later could work.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::RateLimited { .. } | Self::Network(_) | Self::Timeout(_) => true,
            Self::Http { status, .. } => *status == 408 || *status >= 500,
            Self::Stream { kind, .. } => matches!(
                kind.as_deref(),
                Some(
                    "overloaded_error"
                        | "api_error"
                        | "timeout_error"
                        | "server_error"
                        // OpenRouter's names.
                        | "provider_overloaded"
                        | "provider_unavailable"
                        | "server"
                        | "timeout"
                )
            ),
            _ => false,
        }
    }

    pub(crate) fn no_model(provider: &str) -> Self {
        Self::InvalidConfig {
            provider: provider.to_owned(),
            reason: "no model is chosen".to_owned(),
        }
    }
}

fn key_hint(env: &str) -> String {
    if env.is_empty() {
        "add one in Settings".to_owned()
    } else {
        format!("set {env} or add one in Settings")
    }
}

fn retry_hint(after: Option<Duration>) -> String {
    after
        .map(|after| format!(", retry in {} s", after.as_secs_f64().ceil()))
        .unwrap_or_default()
}

fn exit_hint(code: Option<i32>) -> String {
    code.map(|code| format!(" (exit code {code})"))
        .unwrap_or_default()
}
