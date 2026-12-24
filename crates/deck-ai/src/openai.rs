//! Any endpoint that speaks OpenAI's chat completions: OpenAI, OpenRouter, Ollama, LM Studio,
//! llama.cpp, vLLM and others. `POST {base}/chat/completions` with `stream: true`, and
//! `GET {base}/models`.
//!
//! Differences between servers that are handled: reasoning arrives as `reasoning_content` or
//! `reasoning`; the usage report comes with the last text or in a chunk of its own; errors may show
//! up inside the stream; some servers leave out the final `[DONE]`, or answer a streaming request
//! with one JSON document. Only OpenAI itself wants the token limit as `max_completion_tokens`.
//!
//! Run for real against Ollama 0.40.25. The error format was also seen from OpenAI's server; the
//! other servers were not run.

use crate::chat::EventSink;
use crate::http::{Auth, Client, Flow, check_base_url, count, event_json, str_field};
use crate::settings::{AiSettings, OpenAiConfig, ProviderConfig};
use crate::sse::SseEvent;
use crate::{
    AiError, Capabilities, ChatEvent, ChatHandle, ChatRequest, Completion, KeySource, ModelInfo,
    Provider, Readiness, Role, Secrets, StopReason, Usage,
};
use serde_json::{Value, json};

#[derive(Clone)]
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
        let env = &self.config.api_key_env;
        let found = self.secrets.find(&self.id, env);
        match found.map_err(|error| AiError::Local(error.to_string()))? {
            Some((key, source)) => Ok(Some((Auth::Bearer(key), source))),
            None if self.config.requires_key => Err(AiError::MissingKey {
                provider: self.name.clone(),
                env: env.clone(),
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
        match self.auth() {
            Ok(Some((_, source))) => Readiness::Key(source),
            Ok(None) => Readiness::Server(self.config.base_url.clone()),
            Err(error) => Readiness::NotReady(error),
        }
    }

    fn models(&self) -> Result<Vec<ModelInfo>, AiError> {
        let list = self.client()?.get_json("/models")?;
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

    /// Without a model in the request or the settings, the first one the server lists is used.
    fn chat(&self, request: ChatRequest) -> Result<ChatHandle, AiError> {
        request.validate()?;
        let client = self.client()?;
        let model = request.model().unwrap_or(&self.model).to_owned();
        if model.is_empty() && self.config.requires_key {
            // Hosted services list hundreds of models in no useful order.
            return Err(AiError::InvalidConfig {
                provider: self.name.clone(),
                reason: "no model is chosen".to_owned(),
            });
        }
        let lister = self.clone();
        ChatHandle::spawn(&self.id, move |sink, cancel| {
            let model = if model.is_empty() {
                lister.first_model()?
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
        })
    }
}

impl OpenAi {
    fn first_model(&self) -> Result<String, AiError> {
        // Local servers list embedding models too, which cannot chat.
        let chats = |id: &str| {
            let id = id.to_lowercase();
            !["embed", "minilm", "bge-", "rerank"]
                .iter()
                .any(|word| id.contains(word))
        };
        let first = self.models()?.into_iter().find(|model| chats(&model.id));
        first
            .map(|model| model.id)
            .ok_or_else(|| AiError::InvalidConfig {
                provider: self.name.clone(),
                reason: "no model is chosen, and the server has none to offer".to_owned(),
            })
    }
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
        let request = ChatRequest::ask("hi")
            .with_system("s")
            .with_max_tokens(9)
            .with_temperature(0.7);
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
