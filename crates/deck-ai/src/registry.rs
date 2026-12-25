//! The providers the settings describe.

use crate::anthropic::Anthropic;
use crate::harness::{CustomCommand, Detector, Harness};
use crate::openai::OpenAi;
use crate::settings::{AiSettings, BackendConfig, ProviderConfig};
use crate::{AiError, Capabilities, ChatHandle, ChatRequest, KeySource, ModelInfo, Secrets};
use deck_core::paths::Paths;
use parking_lot::RwLock;
use std::path::PathBuf;
use std::sync::Arc;

/// Whether a provider can be used, as far as that can be told without asking it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Readiness {
    /// It has an API key. Whether the key is valid shows with the first request.
    Key(KeySource),
    /// It is a server without a key, at this address. It may not be running.
    Server(String),
    /// It is an installed program. Whether the user is signed in shows with the first request.
    Installed(PathBuf),
    /// It cannot be used; the error says what is missing: a key, a program, or a model.
    NotReady(AiError),
}

/// A backend that answers chat requests.
pub trait Provider: Send + Sync {
    /// The id in the settings.
    fn id(&self) -> &str;

    /// The name to show.
    fn name(&self) -> &str;

    /// The model that is used if the request names none. Empty leaves it to the backend.
    fn default_model(&self) -> &str;

    /// What it honors and reports.
    fn capabilities(&self) -> Capabilities;

    /// Whether it can be used. Reads files, but neither the network nor other programs are involved.
    fn readiness(&self) -> Readiness;

    /// The models on offer. Empty if the backend cannot list them, which does not mean that it has
    /// none. Blocks for up to 30 seconds, so call it from a worker thread.
    fn models(&self) -> Result<Vec<ModelInfo>, AiError>;

    /// Start an answer. Returns at once; problems found later arrive as an event.
    fn chat(&self, request: ChatRequest) -> Result<ChatHandle, AiError>;
}

/// The enabled providers and the defaults for requests.
pub struct Registry {
    paths: Paths,
    secrets: Secrets,
    detector: Detector,
    state: RwLock<State>,
}

struct State {
    settings: AiSettings,
    providers: Vec<Arc<dyn Provider>>,
}

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.state.read();
        let ids: Vec<_> = state.providers.iter().map(|p| p.id().to_owned()).collect();
        f.debug_struct("Registry")
            .field("providers", &ids)
            .finish_non_exhaustive()
    }
}

impl Registry {
    /// The providers of `settings`, with the environment's keys and programs.
    pub fn new(paths: &Paths, settings: AiSettings) -> Self {
        Self::with_parts(paths, settings, Secrets::new(paths), Detector::new())
    }

    /// Like [`new`](Self::new), with other sources of keys and programs.
    pub fn with_parts(
        paths: &Paths,
        settings: AiSettings,
        secrets: Secrets,
        detector: Detector,
    ) -> Self {
        let registry = Self {
            paths: paths.clone(),
            secrets,
            detector,
            state: RwLock::new(State {
                settings: AiSettings::default(),
                providers: Vec::new(),
            }),
        };
        registry.configure(settings);
        registry
    }

    /// Apply changed settings. Running answers are not affected.
    pub fn configure(&self, settings: AiSettings) {
        let mut providers: Vec<Arc<dyn Provider>> = Vec::new();
        for config in settings.providers.iter().filter(|config| config.enabled) {
            if config.id.is_empty() || providers.iter().any(|known| known.id() == config.id) {
                log::warn!(
                    "ignoring an AI provider with the empty or repeated id {:?}",
                    config.id
                );
                continue;
            }
            match self.build(config, &settings) {
                Some(provider) => providers.push(provider),
                // Not why: the reason may quote what the user wrote.
                None => log::warn!(
                    "cannot read the settings of the AI provider {:?}",
                    config.id
                ),
            }
        }
        *self.state.write() = State {
            settings,
            providers,
        };
    }

    fn build(&self, config: &ProviderConfig, settings: &AiSettings) -> Option<Arc<dyn Provider>> {
        let (secrets, detector, paths) = (&self.secrets, &self.detector, &self.paths);
        Some(match &config.backend {
            BackendConfig::Anthropic(own) => {
                Arc::new(Anthropic::new(config, own, settings, secrets))
            }
            BackendConfig::OpenAi(own) => Arc::new(OpenAi::new(config, own, settings, secrets)),
            BackendConfig::Harness(own) => {
                Arc::new(Harness::new(config, own, settings, detector, paths))
            }
            BackendConfig::Command(own) => {
                Arc::new(CustomCommand::new(config, own, settings, detector, paths))
            }
            BackendConfig::Unreadable(_) => return None,
        })
    }

    /// The enabled providers in the order of the settings.
    pub fn providers(&self) -> Vec<Arc<dyn Provider>> {
        self.state.read().providers.clone()
    }

    /// An enabled provider.
    pub fn get(&self, id: &str) -> Result<Arc<dyn Provider>, AiError> {
        let state = self.state.read();
        let found = state.providers.iter().find(|provider| provider.id() == id);
        if let Some(found) = found {
            return Ok(found.clone());
        }
        match state.settings.provider(id) {
            Some(ProviderConfig {
                enabled: true,
                backend: BackendConfig::Unreadable(unreadable),
                ..
            }) => Err(AiError::InvalidConfig {
                provider: id.to_owned(),
                reason: unreadable.reason.clone(),
            }),
            _ => Err(AiError::UnknownProvider(id.to_owned())),
        }
    }

    /// The provider that answers unless another is asked for: the one in the settings, or the first
    /// that has a key or is installed, and has a model if it needs one. A local server is never
    /// picked by itself, because it may not be running.
    pub fn default_provider(&self) -> Result<Arc<dyn Provider>, AiError> {
        let chosen = self
            .state
            .read()
            .settings
            .default_provider
            .trim()
            .to_owned();
        if !chosen.is_empty() {
            return self.get(&chosen);
        }
        self.providers()
            .into_iter()
            .find(|provider| {
                matches!(
                    provider.readiness(),
                    Readiness::Key(_) | Readiness::Installed(_)
                )
            })
            .ok_or(AiError::NoProvider)
    }

    /// Start an answer from the given provider, or from the default one.
    ///
    /// The settings fill in the instructions, the model and the token limit if the request has none.
    pub fn chat(
        &self,
        provider: Option<&str>,
        mut request: ChatRequest,
    ) -> Result<ChatHandle, AiError> {
        let default = self.default_provider();
        let provider = match provider {
            Some(id) => self.get(id)?,
            None => default.clone()?,
        };
        {
            let settings = &self.state.read().settings;
            let some = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
            if request.system.is_none() {
                request.system = some(&settings.system_prompt);
            }
            // The default model belongs to the default provider; another would not know it.
            let is_default = default.is_ok_and(|default| default.id() == provider.id());
            if request.model().is_none() && is_default {
                request.model = some(&settings.default_model);
            }
            if request.max_tokens.is_none() && settings.max_tokens > 0 {
                request.max_tokens = Some(settings.max_tokens);
            }
        }
        provider.chat(request)
    }

    /// The API keys.
    pub fn secrets(&self) -> &Secrets {
        &self.secrets
    }

    /// The finder of installed programs.
    pub fn detector(&self) -> &Detector {
        &self.detector
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(
        change: impl FnOnce(&mut AiSettings),
        env: &'static [(&str, &str)],
    ) -> (tempfile::TempDir, Registry) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::with_root(dir.path());
        let secrets = Secrets::with_env(&paths, move |name| {
            let found = env.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).to_owned())
        });
        let mut settings = AiSettings::default();
        change(&mut settings);
        let detector = Detector::with_dirs([dir.path().to_owned()]);
        let registry = Registry::with_parts(&paths, settings, secrets, detector);
        (dir, registry)
    }

    #[test]
    fn picks_a_ready_provider() {
        let (_dir, none) = registry(|_| {}, &[]);
        assert_eq!(none.default_provider().err(), Some(AiError::NoProvider));
        assert_eq!(
            none.chat(None, ChatRequest::ask("hi")).unwrap_err(),
            AiError::NoProvider
        );
        none.secrets().set("openrouter", "k").unwrap();
        assert_eq!(none.default_provider().unwrap().id(), "openrouter");

        // A key alone is not enough where a model has to be chosen.
        let (_dir, bare) = registry(
            |settings| settings.providers[1].model.clear(),
            &[("OPENAI_API_KEY", "k")],
        );
        assert_eq!(bare.default_provider().err(), Some(AiError::NoProvider));
        let (_dir, chosen) = registry(
            |settings| {
                settings.providers[1].model.clear();
                settings.default_model = "m".into();
            },
            &[("OPENAI_API_KEY", "k")],
        );
        assert_eq!(chosen.default_provider().unwrap().id(), "openai");

        let (_dir, openai) = registry(|_| {}, &[("OPENAI_API_KEY", "k")]);
        assert_eq!(openai.default_provider().unwrap().id(), "openai");
        let (_dir, token) = registry(|_| {}, &[("ANTHROPIC_AUTH_TOKEN", "t")]);
        assert_eq!(token.default_provider().unwrap().id(), "anthropic");
    }

    /// Take the providers away one after the other, so that each is the default once.
    #[cfg(unix)]
    #[test]
    fn every_default_provider_can_start_a_chat() {
        use crate::HarnessKind;
        use std::os::unix::fs::PermissionsExt;
        let mut settings = AiSettings::default();
        for provider in &mut settings.providers {
            // Nothing listens there, and no real server must hear from a test.
            let nowhere = "http://127.0.0.1:9/v1".to_owned();
            match &mut provider.backend {
                BackendConfig::Anthropic(own) => {
                    own.base_url = nowhere;
                    own.api_key_env = "KEY".into();
                }
                BackendConfig::OpenAi(own) => {
                    own.base_url = nowhere;
                    own.api_key_env = if own.requires_key { "KEY" } else { "" }.into();
                }
                _ => {}
            }
        }
        let command = BackendConfig::Command(crate::CommandConfig {
            command: "claude --model {model}".into(),
            ..Default::default()
        });
        settings
            .providers
            .insert(0, ProviderConfig::new("needs-a-model", "", command));
        let (dir, registry) = registry(|own| *own = settings.clone(), &[("KEY", "k")]);
        for kind in HarnessKind::ALL {
            let file = dir.path().join(kind.program());
            std::fs::write(&file, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut seen = Vec::new();
        while let Ok(provider) = registry.default_provider() {
            let id = provider.id().to_owned();
            if let Err(error) = registry.chat(None, ChatRequest::ask("hi")) {
                panic!("{id}: {error}");
            }
            let used = settings.providers.iter_mut().find(|own| own.id == id);
            used.unwrap().enabled = false;
            registry.configure(settings.clone());
            seen.push(id);
        }
        // Gemini cannot be limited to reading, so it waits for the user's permission.
        assert_eq!(seen.len(), 3 + HarnessKind::ALL.len() - 1, "{seen:?}");
        assert!(!seen.contains(&"gemini".to_owned()));
    }

    #[test]
    fn an_unreadable_provider_says_why() {
        let entry = r#"id = "new"
            kind = "telepathy""#;
        let entry: ProviderConfig = deck_core::toml::from_str(entry).unwrap();
        let (_dir, registry) = registry(|settings| settings.providers.push(entry), &[]);
        assert!(registry.providers().iter().all(|known| known.id() != "new"));
        let error = registry.get("new").err().unwrap().to_string();
        assert!(error.contains("telepathy"), "{error}");
    }

    #[test]
    fn errors_say_what_is_missing() {
        let (_dir, registry) = registry(|_| {}, &[]);
        let error = |id: &str| {
            let error = registry.chat(Some(id), ChatRequest::ask("hi").with_model("m"));
            error.unwrap_err().to_string()
        };
        assert!(error("anthropic").contains("ANTHROPIC_API_KEY"));
        assert!(error("claude").contains("npm install -g @anthropic-ai/claude-code"));
        assert!(error("nope").contains("nope"));
    }

    #[test]
    fn disabled_and_repeated_providers_are_left_out() {
        let (_dir, registry) = registry(
            |settings| {
                settings.providers[0].enabled = false;
                let mut copy = settings.providers[1].clone();
                copy.name = "copy".into();
                settings.providers.push(copy);
            },
            &[],
        );
        assert!(registry.get("anthropic").is_err());
        let openai: Vec<_> = registry
            .providers()
            .into_iter()
            .filter(|p| p.id() == "openai")
            .collect();
        assert_eq!(openai.len(), 1);
        assert_ne!(openai[0].name(), "copy");
        registry.configure(AiSettings::default());
        assert!(registry.get("anthropic").is_ok());
    }
}
