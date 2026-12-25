//! Any endpoint that speaks OpenAI's chat completions: OpenAI, OpenRouter, Ollama, LM Studio,
//! llama.cpp, vLLM and others. `POST {base}/chat/completions` with `stream: true`, and
//! `GET {base}/models`.
//!
//! Differences between servers that are handled: reasoning arrives as `reasoning_content` or
//! `reasoning`; the usage report comes with the last text or in a chunk of its own; errors may show
//! up inside the stream; some servers leave out the final `[DONE]`, or answer a streaming request
//! with one JSON document. Only OpenAI itself wants the token limit as `max_completion_tokens`.
//!
//! A local server may be used without choosing a model. The first model it lists that can chat is
//! taken then. Ollama tells what a model can do (`POST /api/show`); for the others, the name has to
//! do.
//!
//! Run for real against Ollama 0.40.25. The error format was also seen from OpenAI's server; the
//! other servers were not run.

use crate::chat::{CancelToken, EventSink};
use crate::http::{
    Auth, Client, Flow, check_base_url, check_key_is_safe, count, event_json, key_env, str_field,
};
use crate::settings::{AiSettings, OpenAiConfig, ProviderConfig};
use crate::sse::SseEvent;
use crate::types::one_line;
use crate::{
    AiError, Capabilities, ChatEvent, ChatHandle, ChatRequest, Completion, KeySource, ModelInfo,
    Provider, Readiness, Role, Secrets, StopReason, Usage,
};
use serde_json::{Value, json};

/// The model of the OpenAI preset: the one OpenAI's list recommends for everyday work.
pub(crate) const OPENAI_MODEL: &str = "gpt-6.2-sol";
/// The model of the OpenRouter preset: its router, which picks a current model for each request.
pub(crate) const OPENROUTER_MODEL: &str = "openrouter/auto";

pub(crate) struct OpenAi {
    id: String,
    name: String,
    model: String,
    config: OpenAiConfig,
    settings: AiSettings,
    secrets: Secrets,
}

impl OpenAi {
    pub(crate) fn new(
        provider: &ProviderConfig,
        config: &OpenAiConfig,
        settings: &AiSettings,
        secrets: &Secrets,
    ) -> Self {
        Self {
            id: provider.id.clone(),
            name: provider.title().to_owned(),
            model: provider.model.trim().to_owned(),
            config: config.clone(),
            settings: settings.clone(),
            secrets: secrets.clone(),
        }
    }

    fn auth(&self) -> Result<Option<(Auth, KeySource)>, AiError> {
        let env = key_env(&self.config.api_key_env, &self.config.base_url);
        let found = self.secrets.find(&self.id, &env);
        match found.map_err(|error| AiError::Local(error.to_string()))? {
            Some((key, source)) => {
                let allowed = self.config.allow_unencrypted_key;
                check_key_is_safe(&self.name, &self.config.base_url, allowed)?;
                Ok(Some((Auth::Bearer(key), source)))
            }
            None if self.config.requires_key => Err(AiError::MissingKey {
                provider: self.name.clone(),
                env,
            }),
            None => Ok(None),
        }
    }

    fn client(&self) -> Result<Client, AiError> {
        Ok(Client {
            base_url: check_base_url(&self.name, &self.config.base_url)?,
            headers: Vec::new(),
            auth: self.auth()?.map(|(auth, _)| auth),
            timeouts: self.settings.timeouts(),
        })
    }
}

fn body(request: &ChatRequest, model: &str, base_url: &str) -> Value {
    let mut messages = Vec::new();
    if let Some(system) = request.system() {
        messages.push(json!({"role": "system", "content": system}));
    }
    messages.extend(request.messages.iter().map(|message| {
        let role = match message.role {
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        json!({"role": role, "content": message.content})
    }));
    let mut body = json!({
        "model": model,
        "messages": messages,
        "stream": true,
        "stream_options": {"include_usage": true},
    });
    if let Some(max_tokens) = request.max_tokens {
        // OpenAI's reasoning models reject the old name, and most other servers ignore the new one.
        let official = base_url.starts_with("https://api.openai.com/");
        let field = if official {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body[field] = max_tokens.into();
    }
    if let Some(temperature) = request.temperature {
        // Through text, so that 0.7 does not become 0.699999988079071.
        let exact: f64 = temperature
            .to_string()
            .parse()
            .unwrap_or(temperature.into());
        body["temperature"] = exact.into();
    }
    body
}

impl Provider for OpenAi {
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
            temperature: true,
            tools: false,
            streams_words: true,
        }
    }

    fn readiness(&self) -> Readiness {
        // Hosted services list hundreds of models in no useful order, so the user has to choose.
        let has_model = !self.model.is_empty()
            || !self.config.requires_key
            || self.settings.default_model_for(&self.id).is_some();
        let usable = check_base_url(&self.name, &self.config.base_url);
        match usable.and_then(|_| self.auth()) {
            Ok(_) if !has_model => Readiness::NotReady(AiError::no_model(&self.name)),
            Ok(Some((_, source))) => Readiness::Key(source),
            Ok(None) => Readiness::Server(self.config.base_url.clone()),
            Err(error) => Readiness::NotReady(error),
        }
    }

    fn models(&self) -> Result<Vec<ModelInfo>, AiError> {
        list_models(&self.client()?, &CancelToken::default())
    }

    /// Without a model in the request or the settings, a server without a key picks one of its own.
    fn chat(&self, request: ChatRequest) -> Result<ChatHandle, AiError> {
        request.validate()?;
        let client = self.client()?;
        let model = request.model().unwrap_or(&self.model).to_owned();
        if model.is_empty() && self.config.requires_key {
            return Err(AiError::no_model(&self.name));
        }
        let name = self.name.clone();
        ChatHandle::spawn(
            &self.id,
            self.settings.show_thinking,
            move |sink, cancel| {
                let model = if model.is_empty() {
                    first_model(&name, &client, cancel)?
                } else {
                    model
                };
                if cancel.is_cancelled() {
                    return Err(AiError::Cancelled);
                }
                let body = body(&request, &model, &client.base_url);
                // Both callbacks need it, but only one of them is ever called.
                let decoder = std::cell::RefCell::new(Decoder::default());
                client.stream(
                    "/chat/completions",
                    &body,
                    cancel,
                    |event| decoder.borrow_mut().event(&event, sink, &client),
                    |value| decoder.borrow_mut().document(&value, sink, &client),
                )?;
                decoder.into_inner().finish()
            },
        )
    }
}

fn list_models(client: &Client, cancel: &CancelToken) -> Result<Vec<ModelInfo>, AiError> {
    let list = client.json("/models", None, cancel)?;
    // A few servers send the bare array. Ollama sends `null` when it has no models.
    let data = list.get("data").unwrap_or(&list);
    if data.is_null() {
        return Ok(Vec::new());
    }
    let data = data
        .as_array()
        .ok_or_else(|| AiError::Protocol("the model list has no data".to_owned()))?;
    Ok(data
        .iter()
        .filter(|model| !str_field(model, "id").is_empty())
        .map(|model| {
            let name = model.get("name").and_then(Value::as_str);
            ModelInfo::new(str_field(model, "id"), name)
        })
        .collect())
}

/// Whether a model may be able to chat, going by its name. Local servers list embedding models too.
pub(crate) fn sounds_like_chat(model: &str) -> bool {
    let model = model.to_lowercase();
    !["embed", "minilm", "bge-", "rerank"]
        .iter()
        .any(|word| model.contains(word))
}

/// The error if a server or program has models, but none for a chat.
pub(crate) fn no_chat_model(provider: &str, models: &[String]) -> AiError {
    let reason = if models.is_empty() {
        "no model is chosen, and there is none to offer".to_owned()
    } else {
        let models = one_line(&models.join(", "), 300);
        format!("no model is chosen, and none of these can chat: {models}")
    };
    AiError::InvalidConfig {
        provider: provider.to_owned(),
        reason,
    }
}

fn first_model(provider: &str, client: &Client, cancel: &CancelToken) -> Result<String, AiError> {
    // Ollama's own API is next to the compatible one.
    let mut ollama = client.base_url.strip_suffix("/v1").map(|root| Client {
        base_url: root.to_owned(),
        ..client.clone()
    });
    let mut others = Vec::new();
    for model in list_models(client, cancel)? {
        let mut can_chat = sounds_like_chat(&model.id);
        if let Some(server) = ollama.as_ref().filter(|_| can_chat) {
            let answer = server.json("/api/show", Some(&json!({"model": model.id})), cancel);
            if cancel.is_cancelled() {
                return Err(AiError::Cancelled);
            }
            let answer = answer.unwrap_or_default();
            match answer["capabilities"].as_array() {
                Some(known) => can_chat = known.iter().any(|word| word == "completion"),
                // Another server, or an old Ollama. It would not know about the next model either.
                None => ollama = None,
            }
        }
        if can_chat {
            return Ok(model.id);
        }
        others.push(model.id);
    }
    Err(no_chat_model(provider, &others))
}

#[derive(Default)]
struct Decoder {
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
        if event.data.trim() == "[DONE]" {
            self.complete = true;
            return Ok(Flow::Break);
        }
        self.chunk(&event_json(event)?, "delta", sink, client)?;
        Ok(Flow::Continue)
    }

    /// The whole answer in one piece, from a server that does not stream.
    fn document(
        &mut self,
        value: &Value,
        sink: &EventSink,
        client: &Client,
    ) -> Result<(), AiError> {
        self.chunk(value, "message", sink, client)?;
        self.complete = value["choices"].is_array();
        Ok(())
    }

    fn chunk(
        &mut self,
        value: &Value,
        part: &str,
        sink: &EventSink,
        client: &Client,
    ) -> Result<(), AiError> {
        if value.get("error").is_some_and(|error| !error.is_null()) {
            return Err(client.stream_error(value));
        }
        if self.model.is_none() && !str_field(value, "model").is_empty() {
            self.model = Some(str_field(value, "model").to_owned());
        }
        if let Some(choice) = value.pointer("/choices/0") {
            let content = &choice[part];
            // OpenRouter sends the same text in both fields for some models.
            let thinking = match str_field(content, "reasoning_content") {
                "" => str_field(content, "reasoning"),
                text => text,
            };
            sink.send(ChatEvent::ThinkingDelta(thinking.to_owned()));
            sink.send(ChatEvent::TextDelta(
                str_field(content, "content").to_owned(),
            ));
            let refusal = str_field(content, "refusal");
            if !refusal.is_empty() {
                sink.send(ChatEvent::TextDelta(refusal.to_owned()));
                self.stop = Some(StopReason::Refusal(None));
            }
            let reason = str_field(choice, "finish_reason");
            if !reason.is_empty() && self.stop.is_none() {
                self.stop = Some(match reason {
                    "stop" => StopReason::EndTurn,
                    "length" => StopReason::MaxTokens,
                    "content_filter" => StopReason::Refusal(None),
                    other => StopReason::Other(other.to_owned()),
                });
            }
        }
        if let Some(usage) = value.get("usage").filter(|usage| usage.is_object()) {
            sink.send(ChatEvent::Usage(Usage {
                input_tokens: count(usage, "/prompt_tokens"),
                output_tokens: count(usage, "/completion_tokens"),
                cached_tokens: count(usage, "/prompt_tokens_details/cached_tokens"),
                // An extension of OpenRouter.
                cost_usd: usage.get("cost").and_then(Value::as_f64),
            }));
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_limit_has_two_names() {
        let request = ChatRequest {
            max_tokens: Some(9),
            temperature: Some(0.7),
            ..ChatRequest::ask("hi").with_system("s")
        };
        let openai = body(&request, "m", "https://api.openai.com/v1");
        assert_eq!(openai["max_completion_tokens"], 9);
        assert!(openai.get("max_tokens").is_none());
        let local = body(&request, "m", "http://localhost:11434/v1");
        assert_eq!(local["max_tokens"], 9);
        assert_eq!(local["temperature"], 0.7);
        assert_eq!(local["messages"][0]["role"], "system");
        let plain = body(&ChatRequest::ask("hi"), "m", "http://localhost:11434/v1");
        assert!(plain.get("max_tokens").is_none() && plain.get("temperature").is_none());
    }
}
