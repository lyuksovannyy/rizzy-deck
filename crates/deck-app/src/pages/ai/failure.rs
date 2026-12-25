//! What to tell the user when there is no answer, and what can be done about it.

use crate::services::AiServiceError;
use deck_ai::{AiError, TimeoutKind};
use gpui_kit::SharedString;

/// Something that may help.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fix {
    /// Ask again.
    Retry,
    /// Enter an API key, or change the settings, of this provider.
    Provider(String),
    /// Look at all the providers.
    Providers,
    /// Run this in a terminal.
    Copy(String),
}

/// Why there is no answer, in the words of the interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    /// What happened.
    pub title: SharedString,
    /// What to do about it.
    pub text: SharedString,
    /// What helps, the best first.
    pub fixes: Vec<Fix>,
}

impl Failure {
    /// A failure with a title and a text.
    pub fn new(
        title: impl Into<SharedString>,
        text: impl Into<SharedString>,
        fixes: Vec<Fix>,
    ) -> Self {
        Self {
            title: title.into(),
            text: text.into(),
            fixes,
        }
    }

    /// What a failed start means. `provider` is the id and `name` the title of who was asked.
    pub fn of_service(error: &AiServiceError, provider: Option<&str>, name: &str) -> Self {
        match error {
            AiServiceError::Ai(error) => Self::of(error, provider, name),
            AiServiceError::Service(error) => {
                Self::new("AI is not available", error.to_string(), vec![Fix::Retry])
            }
        }
    }

    /// What an error of a provider means.
    pub fn of(error: &AiError, provider: Option<&str>, name: &str) -> Self {
        let settings = provider.map_or(Fix::Providers, |id| Fix::Provider(id.to_owned()));
        match error {
            AiError::NoProvider => Self::new(
                "No provider is ready",
                "Add an API key, or install a command line tool such as claude, codex or ollama.",
                vec![Fix::Providers],
            ),
            AiError::UnknownProvider(id) => Self::new(
                format!("{id} is turned off or was removed"),
                "Turn it on in the providers, or choose another one.",
                vec![Fix::Providers],
            ),
            AiError::MissingKey { provider, env } => {
                let text = if env.is_empty() {
                    "Enter it in the provider's settings. It is stored on this computer only."
                        .to_owned()
                } else {
                    format!(
                        "Enter it in the provider's settings, or set {env} before the application starts."
                    )
                };
                Self::new(
                    format!("{provider} needs an API key"),
                    text,
                    vec![settings, Fix::Retry],
                )
            }
            AiError::NotInstalled { program, hint } => {
                let mut fixes: Vec<Fix> = command_in(hint).map(Fix::Copy).into_iter().collect();
                fixes.push(Fix::Retry);
                Self::new(format!("{program} is not installed"), hint.clone(), fixes)
            }
            AiError::InvalidRequest(reason) => Self::new(
                format!("{name} cannot take this question"),
                sentence(reason),
                vec![Fix::Retry],
            ),
            AiError::InvalidConfig { provider, reason } => Self::new(
                format!("The settings of {provider} do not work"),
                sentence(reason),
                vec![settings],
            ),
            AiError::Http {
                status: 401 | 403,
                message,
                ..
            } => Self::new(
                format!("{name} did not accept the API key"),
                format!("Check the key in the provider's settings. The server said: {message}"),
                vec![settings, Fix::Retry],
            ),
            AiError::Http {
                status, message, ..
            } => Self::new(
                format!("{name} answered with an error ({status})"),
                sentence(message),
                vec![Fix::Retry, settings],
            ),
            AiError::RateLimited {
                retry_after,
                message,
            } => Self::new(
                format!("{name} got too many requests"),
                match retry_after {
                    Some(wait) => format!("Try again in {} seconds.", wait.as_secs().max(1)),
                    None => sentence(message),
                },
                vec![Fix::Retry],
            ),
            AiError::Stream { message, .. } => Self::new(
                "The answer was cut off",
                sentence(message),
                vec![Fix::Retry],
            ),
            AiError::Network(reason) => Self::new(
                format!("{name} cannot be reached"),
                format!(
                    "Check the connection, or start the server if it runs on this computer. {}",
                    sentence(reason)
                ),
                vec![Fix::Retry, settings],
            ),
            AiError::Timeout(kind) => Self::new(
                format!("{name} took too long"),
                match kind {
                    TimeoutKind::Connect => "The server did not accept a connection in time.",
                    TimeoutKind::Idle => "Nothing arrived for too long. Settings has the limit.",
                    TimeoutKind::Total => {
                        "The answer was not done in time. Settings has the limit."
                    }
                },
                vec![Fix::Retry],
            ),
            AiError::Cancelled => Self::new("Stopped", "", vec![Fix::Retry]),
            AiError::Harness {
                harness,
                exit_code,
                message,
            } => {
                let title = match exit_code {
                    Some(code) => format!("{harness} failed (exit code {code})"),
                    None => format!("{harness} failed"),
                };
                Self::new(title, sentence(message), vec![Fix::Retry, settings])
            }
            AiError::Protocol(reason) => Self::new(
                format!("The answer of {name} was not understood"),
                sentence(reason),
                vec![Fix::Retry],
            ),
            AiError::Local(reason) => Self::new(
                format!("{name} could not be asked"),
                sentence(reason),
                vec![Fix::Retry],
            ),
        }
    }
}

/// The message with a capital letter and a full stop.
fn sentence(message: &str) -> String {
    let message = message.trim();
    let mut chars = message.chars();
    let mut text: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return String::new(),
    };
    if !text.ends_with(['.', '!', '?', '\u{2026}', ':', '}']) {
        text.push('.');
    }
    text
}

/// The command an installation hint contains, if it has one: the part between backticks, or what
/// follows a colon.
fn command_in(hint: &str) -> Option<String> {
    if let Some((_, rest)) = hint.split_once('`') {
        return rest.split_once('`').map(|(command, _)| command.to_owned());
    }
    let (_, command) = hint.split_once(": ")?;
    let command = command.trim().trim_end_matches('.');
    let starts = [
        "npm ", "bun ", "curl ", "brew ", "pip ", "cargo ", "winget ",
    ];
    starts
        .iter()
        .any(|start| command.starts_with(start))
        .then(|| command.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_key_leads_to_its_provider() {
        let error = AiError::MissingKey {
            provider: "OpenAI API".into(),
            env: "OPENAI_API_KEY".into(),
        };
        let failure = Failure::of(&error, Some("openai"), "OpenAI API");
        assert_eq!(failure.title, "OpenAI API needs an API key");
        assert!(failure.text.contains("OPENAI_API_KEY"));
        assert_eq!(failure.fixes[0], Fix::Provider("openai".into()));
    }

    #[test]
    fn every_hint_of_a_known_tool_is_shown() {
        for kind in deck_ai::HarnessKind::ALL {
            let hint = kind.install_hint();
            let error = AiError::NotInstalled {
                program: kind.id().into(),
                hint: hint.into(),
            };
            let failure = Failure::of(&error, Some(kind.id()), kind.title());
            assert_eq!(failure.text, hint);
        }
    }

    #[test]
    fn sentences_and_commands() {
        assert_eq!(sentence("no such model"), "No such model.");
        assert_eq!(sentence(""), "");
        assert_eq!(
            command_in("Run `npm i -g x` first").as_deref(),
            Some("npm i -g x")
        );
        assert_eq!(
            command_in("Install it with: npm install -g x").as_deref(),
            Some("npm install -g x")
        );
        assert_eq!(command_in("See https://example.com"), None);
    }
}
