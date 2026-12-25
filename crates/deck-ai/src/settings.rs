//! The `ai` section of the settings.

use crate::harness::{HarnessKind, OutputFormat, ToolAccess};
use deck_core::settings::{Section, SettingDescriptor, SettingKind};
use deck_core::toml;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::time::Duration;

/// Everything the user can set about AI. API keys are not part of it, see
/// [`Secrets`](crate::Secrets).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AiSettings {
    /// The id of the provider to use. Empty means the first one that is ready.
    pub default_provider: String,
    /// The model for the default provider. It goes before the provider's own. Empty means the
    /// provider's own.
    pub default_model: String,
    /// Instructions sent with every request that has none of its own.
    pub system_prompt: String,
    /// The longest answer in tokens. 0 leaves it to the provider.
    pub max_tokens: u32,
    /// Show the model's reasoning, where a provider can. Otherwise no
    /// [`ThinkingDelta`](crate::ChatEvent::ThinkingDelta) is sent.
    pub show_thinking: bool,
    /// Seconds to wait for a connection.
    pub connect_timeout_secs: u64,
    /// Seconds without any sign of life before giving up. 0 means no limit.
    pub idle_timeout_secs: u64,
    /// Seconds a whole answer may take. 0 means no limit.
    pub total_timeout_secs: u64,
    /// The providers, in the order they are offered. An entry of the settings file that cannot be read
    /// is kept as [`BackendConfig::Unreadable`].
    pub providers: Vec<ProviderConfig>,
}

impl Default for AiSettings {
    fn default() -> Self {
        Self {
            default_provider: String::new(),
            default_model: String::new(),
            system_prompt: "You are the assistant in a desktop command palette. Answer directly and \
                            briefly, in the language of the question. Use Markdown only where it helps."
                .to_owned(),
            max_tokens: 0,
            show_thinking: true,
            connect_timeout_secs: 15,
            // A local server may load a model from disk before it answers.
            idle_timeout_secs: 300,
            total_timeout_secs: 0,
            providers: ProviderConfig::presets(),
        }
    }
}

impl AiSettings {
    pub(crate) fn timeouts(&self) -> Timeouts {
        let limit = |secs| (secs > 0).then(|| Duration::from_secs(secs));
        Timeouts {
            connect: Duration::from_secs(self.connect_timeout_secs.max(1)),
            idle: limit(self.idle_timeout_secs),
            total: limit(self.total_timeout_secs),
        }
    }

    /// The default model, if it is set and meant for this provider. While no default provider is
    /// chosen, any may turn out to be it.
    pub(crate) fn default_model_for(&self, provider: &str) -> Option<&str> {
        let default = self.default_provider.trim();
        let model = self.default_model.trim();
        (!model.is_empty() && (default.is_empty() || default == provider)).then_some(model)
    }

    /// The settings of a provider, enabled or not.
    pub fn provider(&self, id: &str) -> Option<&ProviderConfig> {
        self.providers.iter().find(|provider| provider.id == id)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeouts {
    pub connect: Duration,
    pub idle: Option<Duration>,
    pub total: Option<Duration>,
}

impl Section for AiSettings {
    const NAME: &'static str = "ai";

    fn descriptors() -> Vec<SettingDescriptor> {
        let new = |key, title, kind| SettingDescriptor::new(Self::NAME, key, title, kind);
        let presets = ProviderConfig::presets();
        let ids: Vec<_> = presets.iter().map(|preset| preset.id.as_str()).collect();
        vec![
            // Text rather than a choice, because the user can add providers.
            new("default_provider", "AI provider", SettingKind::Text)
                .with_description(format!(
                    "Which provider answers. Leave empty to use the first one that is ready. \
                     Built in: {}.",
                    ids.join(", ")
                ))
                .with_keywords(["ask ai", "claude", "chatgpt", "ollama", "backend"]),
            new("default_model", "AI model", SettingKind::Text)
                .with_description("Leave empty to use the provider's model.")
                .with_keywords(["llm"]),
            new("system_prompt", "System prompt", SettingKind::Text)
                .with_description("Instructions sent with every question.")
                .with_keywords(["instructions", "persona"]),
            new(
                "max_tokens",
                "Longest answer",
                SettingKind::number_in(0.0, 128_000.0, 1.0, "tokens"),
            )
            .with_description("0 leaves it to the provider."),
            new("show_thinking", "Show thinking", SettingKind::Toggle)
                .with_description("Show the model's reasoning where the provider offers it.")
                .with_keywords(["reasoning"]),
            new(
                "connect_timeout_secs",
                "Connection timeout",
                SettingKind::number_in(1.0, 120.0, 1.0, "s"),
            ),
            new(
                "idle_timeout_secs",
                "Silence timeout",
                SettingKind::number_in(0.0, 3600.0, 1.0, "s"),
            )
            .with_description("Give up when nothing arrives for this long. 0 means never."),
            new(
                "total_timeout_secs",
                "Answer timeout",
                SettingKind::number_in(0.0, 86_400.0, 1.0, "s"),
            )
            .with_description("Give up when an answer takes this long. 0 means never."),
            new("providers", "AI providers", SettingKind::List)
                .with_description("HTTP APIs, local servers and command line tools.")
                .with_keywords(["api", "endpoint", "harness", "cli"]),
        ]
    }
}

/// One entry of the providers list.
///
/// Reading one always works, so that a mistake in one entry does not cost the others: see
/// [`BackendConfig::Unreadable`].
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderConfig {
    /// Identifies the provider in requests, settings and the secrets file.
    pub id: String,
    /// The name to show. Empty shows the id.
    pub name: String,
    /// Disabled providers are kept but not offered.
    pub enabled: bool,
    /// The model to use unless a request names one. For a harness, empty means its own default. A
    /// server that needs a key cannot be used without a model.
    pub model: String,
    /// What kind of backend it is.
    pub backend: BackendConfig,
}

/// A [`ProviderConfig`] as it is stored.
#[derive(Serialize, Deserialize)]
struct Entry {
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default)]
    model: String,
    #[serde(flatten)]
    backend: BackendConfig,
}

impl Serialize for ProviderConfig {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let BackendConfig::Unreadable(unreadable) = &self.backend {
            return unreadable.entry.serialize(serializer);
        }
        let own = self.clone();
        let entry = Entry {
            id: own.id,
            name: own.name,
            enabled: own.enabled,
            model: own.model,
            backend: own.backend,
        };
        entry.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ProviderConfig {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let stored = toml::Value::deserialize(deserializer)?;
        Ok(match stored.clone().try_into::<Entry>() {
            Ok(entry) => Self {
                id: entry.id,
                name: entry.name,
                enabled: entry.enabled,
                model: entry.model,
                backend: entry.backend,
            },
            Err(error) => {
                let text = |key| stored.get(key).and_then(toml::Value::as_str);
                Self {
                    id: text("id").unwrap_or_default().to_owned(),
                    name: text("name").unwrap_or_default().to_owned(),
                    enabled: stored.get("enabled").and_then(toml::Value::as_bool) != Some(false),
                    model: text("model").unwrap_or_default().to_owned(),
                    backend: BackendConfig::Unreadable(UnreadableProvider {
                        reason: error.message().trim().to_owned(),
                        entry: stored,
                    }),
                }
            }
        })
    }
}

/// An entry of the providers list that this version does not understand.
#[derive(Debug, Clone, PartialEq)]
pub struct UnreadableProvider {
    /// The entry. It is saved like this again; changes to the other fields of its [`ProviderConfig`]
    /// are not.
    pub entry: toml::Value,
    /// What is wrong with it. May quote it.
    pub reason: String,
}

/// The kinds of backends and their settings. In the settings file, `kind` says which one it is.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BackendConfig {
    /// The Anthropic Messages API.
    Anthropic(AnthropicConfig),
    /// An endpoint that speaks OpenAI's chat completions.
    OpenAi(OpenAiConfig),
    /// An installed command line tool with a known output format.
    Harness(HarnessConfig),
    /// Any other command line tool.
    Command(CommandConfig),
    /// An entry with a mistake, or from a newer version. It is kept in the file but not offered.
    #[serde(skip)]
    Unreadable(UnreadableProvider),
}

/// Settings of the Anthropic Messages API.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AnthropicConfig {
    /// The server, without `/v1/messages`.
    pub base_url: String,
    /// The environment variable with the key. Empty means `ANTHROPIC_API_KEY` or
    /// `ANTHROPIC_AUTH_TOKEN` for Anthropic's own server and none for any other.
    pub api_key_env: String,
    /// Send the key although the address starts with `http://` and is not on this computer, see
    /// [`sends_in_clear`](crate::sends_in_clear).
    pub allow_unencrypted_key: bool,
    /// Let another Claude model answer when the chosen one's safety filter declines (the API's
    /// `fallbacks: "default"`, a beta feature). Only used with Anthropic's own server and with
    /// models that support it.
    pub refusal_fallback: bool,
}

impl Default for AnthropicConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.anthropic.com".to_owned(),
            api_key_env: String::new(),
            allow_unencrypted_key: false,
            refusal_fallback: true,
        }
    }
}

/// Settings of an OpenAI-compatible endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenAiConfig {
    /// The server with its version, such as `http://localhost:11434/v1`.
    pub base_url: String,
    /// The environment variable with the key. Empty means the usual one for the servers of OpenAI
    /// (`OPENAI_API_KEY`) and OpenRouter (`OPENROUTER_API_KEY`) and none for any other.
    pub api_key_env: String,
    /// Whether requests without a key are pointless. A key is sent whenever there is one. Without
    /// this, a request without a model gets the server's first one that can chat.
    pub requires_key: bool,
    /// Send the key although the address starts with `http://` and is not on this computer, see
    /// [`sends_in_clear`](crate::sends_in_clear).
    pub allow_unencrypted_key: bool,
}

impl Default for OpenAiConfig {
    fn default() -> Self {
        Self {
            base_url: "https://api.openai.com/v1".to_owned(),
            api_key_env: String::new(),
            requires_key: true,
            allow_unencrypted_key: false,
        }
    }
}

/// Settings of a known command line tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HarnessConfig {
    /// Which tool.
    pub harness: HarnessKind,
    /// Its program, if it is not on `PATH` under its usual name.
    #[serde(default)]
    pub program: String,
    /// Added to the command line.
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// What the tool may do on this computer.
    #[serde(default)]
    pub tools: ToolAccess,
    /// The directory it runs in. Empty uses an empty directory in the cache, so that no project's
    /// instructions or files get into the answer.
    #[serde(default)]
    pub working_dir: String,
}

/// Settings of a user-defined command.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandConfig {
    /// The program and its arguments, with quotes where needed. No shell is involved.
    ///
    /// `{prompt}`, `{system}` and `{model}` are replaced inside arguments. Without `{prompt}` the
    /// prompt is written to the standard input, which is better: other users of the computer can see
    /// arguments. See [`check_command_line`](crate::check_command_line) for what is refused.
    pub command: String,
    /// What the command prints.
    pub format: OutputFormat,
    /// The directory it runs in, see [`HarnessConfig::working_dir`].
    pub working_dir: String,
}

fn yes() -> bool {
    true
}

impl ProviderConfig {
    /// A new, enabled provider.
    pub fn new(id: impl Into<String>, name: impl Into<String>, backend: BackendConfig) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            enabled: true,
            model: String::new(),
            backend,
        }
    }

    /// Set the model.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// The name to show.
    pub fn title(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }

    /// The providers of a fresh installation.
    pub fn presets() -> Vec<Self> {
        // The variables for the keys follow from the addresses, so they are not sent elsewhere when the
        // user changes an address.
        let open_ai = |id: &str, name: &str, url: &str, requires_key: bool| {
            let config = OpenAiConfig {
                base_url: url.to_owned(),
                requires_key,
                ..OpenAiConfig::default()
            };
            Self::new(id, name, BackendConfig::OpenAi(config))
        };
        let mut presets = vec![
            Self::new(
                "anthropic",
                "Anthropic API",
                BackendConfig::Anthropic(AnthropicConfig::default()),
            )
            .with_model(crate::anthropic::DEFAULT_MODEL),
            open_ai("openai", "OpenAI API", "https://api.openai.com/v1", true)
                .with_model(crate::openai::OPENAI_MODEL),
            open_ai(
                "openrouter",
                "OpenRouter",
                "https://openrouter.ai/api/v1",
                true,
            )
            .with_model(crate::openai::OPENROUTER_MODEL),
        ];
        presets.extend(HarnessKind::ALL.map(|harness| {
            let config = HarnessConfig {
                harness,
                program: String::new(),
                extra_args: Vec::new(),
                tools: ToolAccess::default(),
                working_dir: String::new(),
            };
            Self::new(
                harness.id(),
                harness.title(),
                BackendConfig::Harness(config),
            )
        }));
        presets.extend([
            open_ai(
                "ollama-api",
                "Ollama server",
                "http://localhost:11434/v1",
                false,
            ),
            open_ai("lm-studio", "LM Studio", "http://localhost:1234/v1", false),
            open_ai(
                "llama-cpp",
                "llama.cpp server",
                "http://localhost:8080/v1",
                false,
            ),
            open_ai("vllm", "vLLM", "http://localhost:8000/v1", false),
        ]);
        presets
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::{paths::Paths, settings::SettingsStore};

    #[test]
    fn survives_the_store() {
        let store = SettingsStore::in_memory();
        store.register::<AiSettings>();
        assert_eq!(store.get::<AiSettings>(), AiSettings::default());
        let mut settings = AiSettings {
            default_provider: "mine".into(),
            ..AiSettings::default()
        };
        settings.providers.push(ProviderConfig::new(
            "mine",
            "",
            BackendConfig::Command(CommandConfig {
                command: "llm {prompt}".into(),
                ..CommandConfig::default()
            }),
        ));
        store.set(&settings).unwrap();
        assert_eq!(store.get::<AiSettings>(), settings);
    }

    #[test]
    fn descriptors_match_the_fields() {
        let table = toml::Table::try_from(AiSettings::default()).unwrap();
        for descriptor in AiSettings::descriptors() {
            assert!(table.contains_key(&descriptor.key), "{}", descriptor.key);
        }
    }

    #[test]
    fn a_provider_can_be_written_by_hand() {
        let text = r#"
            [[providers]]
            id = "work"
            kind = "open_ai"
            base_url = "https://llm.example.com/v1"

            [[providers]]
            id = "cc"
            kind = "harness"
            harness = "claude"
            extra_args = ["--effort", "low"]
        "#;
        let settings: AiSettings = toml::from_str(text).unwrap();
        let work = settings.provider("work").unwrap();
        assert!(work.enabled);
        let BackendConfig::OpenAi(config) = &work.backend else {
            panic!("{work:?}");
        };
        assert_eq!(config.base_url, "https://llm.example.com/v1");
        assert_eq!(config.api_key_env, "", "a vendor's key is not for others");
        assert!(matches!(
            &settings.provider("cc").unwrap().backend,
            BackendConfig::Harness(c) if c.harness == HarnessKind::Claude && c.extra_args.len() == 2
        ));
    }

    #[test]
    fn a_bad_entry_costs_only_itself() {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        paths.create_all().unwrap();
        let text = r#"
            [ai]
            default_provider = "mine"

            [[ai.providers]]
            id = "new"
            name = "From a newer version"
            kind = "harness"
            harness = "aider"
            extra = { a = [1, 2] }

            [[ai.providers]]
            id = "mine"
            kind = "command"
            command = "llm {prompt}"

            [[ai.providers]]
            kind = "command"
            command = "has no id"
        "#;
        std::fs::write(paths.settings_file(), text).unwrap();
        let store = SettingsStore::open(&paths).unwrap();
        store.register::<AiSettings>();
        let settings: AiSettings = store.get();
        assert_eq!(settings.providers.len(), 3);
        let mine = settings.provider("mine").unwrap();
        assert!(matches!(&mine.backend, BackendConfig::Command(c) if c.command == "llm {prompt}"));
        let new = settings.provider("new").unwrap();
        assert_eq!(new.title(), "From a newer version");
        let BackendConfig::Unreadable(unreadable) = &new.backend else {
            panic!("{new:?}");
        };
        assert!(unreadable.reason.contains("aider"), "{unreadable:?}");

        // Changing something else keeps the entry as it was.
        store
            .update(|settings: &mut AiSettings| settings.providers[1].model = "m".into())
            .unwrap();
        store.save().unwrap();
        let saved = std::fs::read_to_string(paths.settings_file()).unwrap();
        let saved: toml::Table = toml::from_str(&saved).unwrap();
        let before: toml::Table = toml::from_str(text).unwrap();
        let entries = |table: &toml::Table| table["ai"]["providers"].as_array().unwrap().clone();
        assert_eq!(entries(&saved)[0], entries(&before)[0]);
        assert_eq!(entries(&saved)[1]["model"].as_str(), Some("m"));
        assert_eq!(entries(&saved)[2], entries(&before)[2]);
    }

    #[test]
    fn preset_ids_are_unique() {
        let mut ids: Vec<_> = ProviderConfig::presets()
            .into_iter()
            .map(|p| p.id)
            .collect();
        let count = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), count);
    }
}
