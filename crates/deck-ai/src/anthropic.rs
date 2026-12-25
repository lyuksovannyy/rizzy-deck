//! The Anthropic Messages API: `POST /v1/messages` with `stream: true`, and `GET /v1/models`.
//!
//! Written against API version `2026-10-21`. That version accepts no `temperature`, so
//! [`ChatRequest::temperature`] is left out and [`Capabilities::temperature`] is false.
//!
//! The key comes from the configured variable, then from the secrets file. For Anthropic's own server
//! the variable is `ANTHROPIC_API_KEY` unless another is configured, and an OAuth token in
//! `ANTHROPIC_AUTH_TOKEN` is accepted too. Neither is sent to any other server, unless the settings
//! name the variable for it.
//!
//! The request and error shapes were checked against Anthropic's documentation, and the 401 answer
//! against the real server. No key was available on the development machine, so a successful answer
//! was only tested with a recorded transcript; the same event stream was seen live through Claude
//! Code, which passes it on.

use crate::chat::{CancelToken, EventSink};
use crate::http::{
    Auth, Client, Flow, check_base_url, check_key_is_safe, count, event_json, key_env,
    official_key_env, str_field,
};
use crate::settings::{AiSettings, AnthropicConfig, ProviderConfig};
use crate::sse::SseEvent;
use crate::{
    AiError, Capabilities, ChatEvent, ChatHandle, ChatRequest, Completion, KeySource, ModelInfo,
    Provider, Readiness, Role, Secrets, StopReason, Usage,
};
use serde_json::{Value, json};

/// The model used unless the settings or the request name another.
pub const DEFAULT_MODEL: &str = "claude-opus-5-6";

const VERSION: &str = "2026-10-21";
const OFFICIAL_URL: &str = "https://api.anthropic.com";
const KEY_ENV: &str = "ANTHROPIC_API_KEY";
const TOKEN_ENV: &str = "ANTHROPIC_AUTH_TOKEN";
const FALLBACK_BETA: &str = "server-side-fallback-2026-07-01";
/// The limit covers thinking too, so a low one cuts answers off. Every current model allows this.
const DEFAULT_MAX_TOKENS: u32 = 64_000;

pub(crate) struct Anthropic {
    id: String,
    name: String,
    model: String,
    config: AnthropicConfig,
    settings: AiSettings,
    secrets: Secrets,
}

impl Anthropic {
    pub(crate) fn new(
        provider: &ProviderConfig,
        config: &AnthropicConfig,
        settings: &AiSettings,
        secrets: &Secrets,
    ) -> Self {
        let model = provider.model.trim();
        Self {
            id: provider.id.clone(),
            name: provider.title().to_owned(),
            model: if model.is_empty() {
                DEFAULT_MODEL
            } else {
                model
            }
            .to_owned(),
            config: config.clone(),
            settings: settings.clone(),
            secrets: secrets.clone(),
        }
    }

    fn auth(&self) -> Result<(Auth, KeySource), AiError> {
        let found = self.find_key()?;
        let allowed = self.config.allow_unencrypted_key;
        check_key_is_safe(&self.name, &self.config.base_url, allowed)?;
        Ok(found)
    }

    fn find_key(&self) -> Result<(Auth, KeySource), AiError> {
        let url = &self.config.base_url;
        let env = key_env(&self.config.api_key_env, url);
        if let Some(key) = self.secrets.env_key(&env) {
            let auth = if env == TOKEN_ENV {
                Auth::Bearer(key)
            } else {
                Auth::XApiKey(key)
            };
            return Ok((auth, KeySource::Environment(env)));
        }
        if official_key_env(url) == KEY_ENV
            && let Some(token) = self.secrets.env_key(TOKEN_ENV)
        {
            return Ok((
                Auth::Bearer(token),
                KeySource::Environment(TOKEN_ENV.to_owned()),
            ));
        }
        let stored = self.secrets.find(&self.id, "");
        match stored.map_err(|error| AiError::Local(error.to_string()))? {
            Some((key, source)) => Ok((Auth::XApiKey(key), source)),
            None => Err(AiError::MissingKey {
                provider: self.name.clone(),
                env,
            }),
        }
    }

    fn client(&self) -> Result<Client, AiError> {
        let url = check_base_url(&self.name, &self.config.base_url)?;
        // The other endpoints have the version in their base URL, so expect it here as well.
        let url = url.strip_suffix("/v1").unwrap_or(&url).to_owned();
        Ok(Client {
            base_url: url,
            headers: vec![("anthropic-version", VERSION.to_owned())],
            auth: Some(self.auth()?.0),
            timeouts: self.settings.timeouts(),
        })
    }

    fn body(&self, request: &ChatRequest, model: &str, fallback: bool) -> Value {
        let messages: Vec<Value> = request
            .messages
            .iter()
            .map(|message| {
                let role = match message.role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                };
                json!({"role": role, "content": message.content})
            })
            .collect();
        let mut body = json!({
            "model": model,
            "max_tokens": request.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS),
            "stream": true,
        });
        if let Some(system) = request.system() {
            body["system"] = system.into();
        }
        if messages.len() > 1 {
            // A conversation is sent again with every turn, so let the server keep it.
            body["cache_control"] = json!({"type": "ephemeral"});
        }
        body["messages"] = messages.into();
        if self.settings.show_thinking && has_adaptive_thinking(model) {
            // Without `display`, current models think but send empty thinking blocks.
            body["thinking"] = json!({"type": "adaptive", "display": "summarized"});
        }
        if fallback {
            body["fallbacks"] = "default".into();
        }
        body
    }
}

/// Whether the model takes `thinking: {type: "adaptive"}`: all Claude models since 4.6.
fn has_adaptive_thinking(model: &str) -> bool {
    const OLDER: [&str; 7] = [
        "claude-2",
        "claude-3",
        "claude-instant",
        "-4-0",
        "-4-1",
        "-4-2025",
        "-4-5",
    ];
    model.contains("claude") && !OLDER.iter().any(|old| model.contains(old))
}

/// Whether the API can let another model answer when this one declines.
fn has_refusal_fallback(url: &str, model: &str) -> bool {
    const MODELS: [&str; 4] = [
        "claude-fable-5",
        "claude-opus-5",
        "claude-sonnet-5-5",
        "claude-sonnet-5-6",
    ];
    url == OFFICIAL_URL && MODELS.iter().any(|known| model.starts_with(known))
}

impl Provider for Anthropic {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn default_model(&self) -> &str {
        &self.model
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            max_tokens: true,
            temperature: false,
            tools: false,
            streams_words: true,
        }
    }

    fn readiness(&self) -> Readiness {
        let usable = check_base_url(&self.name, &self.config.base_url);
        match usable.and_then(|_| self.auth()) {
            Ok((_, source)) => Readiness::Key(source),
            Err(error) => Readiness::NotReady(error),
        }
    }

    fn models(&self) -> Result<Vec<ModelInfo>, AiError> {
        let cancel = CancelToken::default();
        let list = self
            .client()?
            .json("/v1/models?limit=1000", None, &cancel)?;
        let data = list.get("data").and_then(Value::as_array);
        let data =
            data.ok_or_else(|| AiError::Protocol("the model list has no data".to_owned()))?;
        Ok(data
            .iter()
            .filter(|model| !str_field(model, "id").is_empty())
            .map(|model| {
                let name = model.get("display_name").and_then(Value::as_str);
                ModelInfo::new(str_field(model, "id"), name)
            })
            .collect())
    }

    fn chat(&self, request: ChatRequest) -> Result<ChatHandle, AiError> {
        request.validate()?;
        let mut client = self.client()?;
        let model = request.model().unwrap_or(&self.model);
        let fallback =
            self.config.refusal_fallback && has_refusal_fallback(&client.base_url, model);
        if fallback {
            client
                .headers
                .push(("anthropic-beta", FALLBACK_BETA.to_owned()));
        }
        if request.temperature.is_some() {
            log::debug!("{}: the API takes no temperature, leaving it out", self.id);
        }
        let body = self.body(&request, model, fallback);
        ChatHandle::spawn(
            &self.id,
            self.settings.show_thinking,
            move |sink, cancel| {
                let mut decoder = Decoder::default();
                client.stream(
                    "/v1/messages",
                    &body,
                    cancel,
                    |event| decoder.event(&event, sink, &client),
                    |_| Err(AiError::Protocol("the server does not stream".to_owned())),
                )?;
                decoder.finish()
            },
        )
    }
}

/// Follows the events of one message.
#[derive(Default)]
struct Decoder {
    usage: Usage,
    model: Option<String>,
    stop: Option<StopReason>,
    complete: bool,
}

impl Decoder {
    fn event(
        &mut self,
        event: &SseEvent,
        sink: &EventSink,
        client: &Client,
    ) -> Result<Flow, AiError> {
        let value = event_json(event)?;
        match str_field(&value, "type") {
            "message_start" => {
                let message = &value["message"];
                self.model = message["model"].as_str().map(str::to_owned);
                self.report_usage(&message["usage"], sink);
            }
            "content_block_start" => {
                let block = &value["content_block"];
                match str_field(block, "type") {
                    "text" => sink.send(ChatEvent::TextDelta(str_field(block, "text").to_owned())),
                    // Another model took over after a refusal.
                    "fallback" => {
                        let to = block.pointer("/to/model").and_then(Value::as_str);
                        self.model = to.map(str::to_owned).or(self.model.take());
                    }
                    _ => {}
                }
            }
            "content_block_delta" => {
                let delta = &value["delta"];
                match str_field(delta, "type") {
                    "text_delta" => {
                        sink.send(ChatEvent::TextDelta(str_field(delta, "text").to_owned()));
                    }
                    "thinking_delta" => {
                        sink.send(ChatEvent::ThinkingDelta(
                            str_field(delta, "thinking").to_owned(),
                        ));
                    }
                    // Signatures, citations, and what later versions add.
                    _ => {}
                }
            }
            "message_delta" => {
                let delta = &value["delta"];
                if let Some(reason) = delta["stop_reason"].as_str() {
                    self.stop = Some(stop_reason(reason, &delta["stop_details"]));
                }
                self.report_usage(&value["usage"], sink);
            }
            "message_stop" => {
                self.complete = true;
                return Ok(Flow::Break);
            }
            "error" => return Err(client.stream_error(&value)),
            // `ping`, `content_block_stop`, and what later versions add.
            _ => {}
        }
        Ok(Flow::Continue)
    }

    fn report_usage(&mut self, usage: &Value, sink: &EventSink) {
        if !usage.is_object() {
            return;
        }
        // The counts are totals, and a later report may leave some out.
        let updated = read_usage(usage);
        self.usage = Usage {
            input_tokens: updated.input_tokens.max(self.usage.input_tokens),
            output_tokens: updated.output_tokens.max(self.usage.output_tokens),
            cached_tokens: updated.cached_tokens.max(self.usage.cached_tokens),
            cost_usd: None,
        };
        sink.send(ChatEvent::Usage(self.usage));
    }

    fn finish(self) -> Result<Completion, AiError> {
        if !self.complete && self.stop.is_none() {
            return Err(AiError::Protocol(
                "the answer ended in the middle".to_owned(),
            ));
        }
        Ok(Completion {
            stop: self.stop.unwrap_or(StopReason::EndTurn),
            model: self.model,
        })
    }
}

/// Convert Anthropic's counters, where `input_tokens` leaves out cached tokens.
pub(crate) fn read_usage(usage: &Value) -> Usage {
    let cached = count(usage, "/cache_read_input_tokens");
    Usage {
        input_tokens: count(usage, "/input_tokens")
            + cached
            + count(usage, "/cache_creation_input_tokens"),
        output_tokens: count(usage, "/output_tokens"),
        cached_tokens: cached,
        cost_usd: None,
    }
}

pub(crate) fn stop_reason(reason: &str, details: &Value) -> StopReason {
    match reason {
        "end_turn" | "stop_sequence" => StopReason::EndTurn,
        "max_tokens" => StopReason::MaxTokens,
        "refusal" => {
            let text = |key| details.get(key).and_then(Value::as_str).map(str::to_owned);
            StopReason::Refusal(text("explanation").or_else(|| text("category")))
        }
        other => StopReason::Other(other.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn features_by_model() {
        for new in [
            "claude-opus-5-6",
            "claude-sonnet-4-6",
            "claude-haiku-5-5",
            "claude-opus-4-8",
        ] {
            assert!(has_adaptive_thinking(new), "{new}");
        }
        for old in [
            "claude-haiku-4-5",
            "claude-3-7-sonnet-latest",
            "claude-opus-4-1",
            "kimi-k3",
        ] {
            assert!(!has_adaptive_thinking(old), "{old}");
        }
        assert!(has_refusal_fallback(OFFICIAL_URL, DEFAULT_MODEL));
        assert!(!has_refusal_fallback(OFFICIAL_URL, "claude-haiku-5-5"));
        assert!(!has_refusal_fallback(
            "https://proxy.example.com",
            DEFAULT_MODEL
        ));
    }

    #[test]
    fn refusals_carry_the_reason() {
        let details = json!({"type": "refusal", "category": "cyber", "explanation": null});
        assert_eq!(
            stop_reason("refusal", &details),
            StopReason::Refusal(Some("cyber".into()))
        );
        assert_eq!(
            stop_reason("refusal", &Value::Null),
            StopReason::Refusal(None)
        );
        assert_eq!(
            stop_reason("pause_turn", &Value::Null),
            StopReason::Other("pause_turn".into())
        );
    }
}
