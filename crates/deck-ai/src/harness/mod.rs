//! Local command line tools as backends.
//!
//! Each request runs the tool once, without its terminal UI. The prompt goes to the standard input,
//! so it does not show up in process lists and may be longer than a command line. A conversation is
//! sent as a transcript, because the tools keep no session (`--no-session-persistence`,
//! `--ephemeral`, `--no-session`; opencode has no such option, so its sessions are archived).
//!
//! | Tool | Command | Checked with |
//! |---|---|---|
//! | Claude Code | `claude -p --output-format stream-json --include-partial-messages --verbose` | 2.1.354 |
//! | Codex | `codex exec --json --ephemeral -` | 0.179.0 |
//! | omp | `omp -p --mode json --no-session` | 19.8.14 |
//! | opencode | `opencode run --format json` | 2.6.7 |
//! | Ollama | `ollama run MODEL --hidethinking --nowordwrap` | 0.40.25 |
//! | pi | `pi -p --mode json --no-session` | not run, from its documentation |
//! | Gemini CLI | `gemini --output-format stream-json` | not run, from its documentation and source |
//!
//! Codex and opencode send whole messages in these modes, the others stream words. `ollama run`
//! streams the bare answer; its thinking is hidden, because it could not be told apart reliably. Use
//! Ollama's HTTP server for thinking, temperature and token counts.
//!
//! Some tools repeat a failed request by themselves. omp did so for minutes while its model server was
//! down, and sent nothing meanwhile; cancelling works during that time too.
//!
//! By default a tool may only read files, see [`ToolAccess`], and runs in an empty directory.

mod command;
mod detect;
mod parse;
mod process;
mod text;

pub use detect::{Detector, Install};

use crate::chat::CancelToken;
use crate::settings::{AiSettings, CommandConfig, HarnessConfig, ProviderConfig, Timeouts};
use crate::{AiError, Capabilities, ChatHandle, ChatRequest, ModelInfo, Provider, Readiness, Role};
use deck_core::paths::Paths;
use parse::{Ending, Parser};
use process::Program;
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::time::Duration;

/// The directory in the cache where harnesses run.
const WORK_DIR: &str = "ai-workspace";

/// A command line tool with a built-in integration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HarnessKind {
    /// Claude Code, by Anthropic.
    Claude,
    /// Codex, by OpenAI.
    Codex,
    /// omp, a fork of pi.
    Omp,
    /// opencode.
    OpenCode,
    /// The Gemini CLI, by Google.
    Gemini,
    /// pi.
    Pi,
    /// `ollama run`.
    Ollama,
}

/// What a harness may do on this computer while it answers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolAccess {
    /// Use no tools. Codex, opencode and Gemini cannot turn them all off and are limited to reading.
    None,
    /// Read and search files, but change nothing and run nothing that changes something.
    #[default]
    ReadOnly,
    /// Whatever the tool's own configuration allows, including commands and MCP servers.
    Configured,
}

/// What a harness prints.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    /// The answer as plain text. Terminal control sequences are removed.
    #[default]
    Text,
    /// The `stream-json` lines of Claude Code.
    Claude,
    /// The lines of `codex exec --json`.
    Codex,
    /// The lines of `pi --mode json` and `omp --mode json`.
    Pi,
    /// The lines of `opencode run --format json`.
    OpenCode,
    /// The `stream-json` lines of the Gemini CLI.
    Gemini,
}

impl HarnessKind {
    /// Every harness, in the order they are preferred.
    pub const ALL: [Self; 7] = [
        Self::Claude,
        Self::Codex,
        Self::Omp,
        Self::OpenCode,
        Self::Gemini,
        Self::Pi,
        Self::Ollama,
    ];

    /// A short id, also used in the settings file.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Omp => "omp",
            Self::OpenCode => "opencode",
            Self::Gemini => "gemini",
            Self::Pi => "pi",
            Self::Ollama => "ollama",
        }
    }

    /// The name to show.
    pub const fn title(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Omp => "omp",
            Self::OpenCode => "opencode",
            Self::Gemini => "Gemini CLI",
            Self::Pi => "pi",
            Self::Ollama => "Ollama",
        }
    }

    /// The name of the program.
    pub const fn program(self) -> &'static str {
        self.id()
    }

    /// How to install it.
    pub const fn install_hint(self) -> &'static str {
        match self {
            Self::Claude => "Install it with: npm install -g @anthropic-ai/claude-code",
            Self::Codex => "Install it with: npm install -g @openai/codex",
            Self::Omp => "Install it with: bun install -g @oh-my-pi/pi-coding-agent",
            Self::OpenCode => "Install it with: npm install -g opencode-ai",
            Self::Gemini => "Install it with: npm install -g @google/gemini-cli",
            Self::Pi => {
                "Install it with: npm install -g --ignore-scripts @earendil-works/pi-coding-agent"
            }
            Self::Ollama => "Get it from https://ollama.com/download",
        }
    }

    /// What it prints with the arguments used here.
    pub const fn output_format(self) -> OutputFormat {
        match self {
            Self::Claude => OutputFormat::Claude,
            Self::Codex => OutputFormat::Codex,
            Self::Omp | Self::Pi => OutputFormat::Pi,
            Self::OpenCode => OutputFormat::OpenCode,
            Self::Gemini => OutputFormat::Gemini,
            Self::Ollama => OutputFormat::Text,
        }
    }

    /// Whether instructions can be passed apart from the prompt, as a file.
    const fn takes_system_file(self) -> bool {
        matches!(self, Self::Claude | Self::Omp | Self::Pi)
    }
}

/// The conversation as one prompt.
fn prompt_text(request: &ChatRequest, with_system: bool) -> String {
    let mut prompt = String::new();
    if let Some(system) = request.system().filter(|_| with_system) {
        prompt.push_str(system);
        prompt.push_str("\n\n");
    }
    let (last, earlier) = match request.messages.split_last() {
        Some((last, earlier)) => (last, earlier),
        None => return prompt,
    };
    if !earlier.is_empty() {
        prompt.push_str("This is our conversation so far:\n\n");
        for message in earlier {
            prompt.push_str(match message.role {
                Role::User => "<user>\n",
                Role::Assistant => "<assistant>\n",
            });
            prompt.push_str(message.content.trim());
            prompt.push_str(match message.role {
                Role::User => "\n</user>\n\n",
                Role::Assistant => "\n</assistant>\n\n",
            });
        }
        prompt.push_str("Reply to my next message:\n\n");
    }
    prompt.push_str(&last.content);
    prompt
}

/// The arguments for one request.
fn arguments(
    kind: HarnessKind,
    config: &HarnessConfig,
    model: &str,
    system_file: Option<&std::path::Path>,
    show_thinking: bool,
) -> Vec<OsString> {
    use ToolAccess::{Configured, None as NoTools, ReadOnly};
    let mut args: Vec<OsString> = Vec::new();
    let mut add = |new: &[&str]| args.extend(new.iter().map(OsString::from));
    let access = config.tools;
    // One word, because some options take any number of words after them.
    let joined = |option: &str, value: &std::path::Path| {
        let mut word = OsString::from(option);
        word.push("=");
        word.push(value);
        word
    };
    match kind {
        HarnessKind::Claude => {
            add(&[
                "-p",
                "--output-format",
                "stream-json",
                "--include-partial-messages",
            ]);
            add(&["--verbose", "--no-session-persistence"]);
            match access {
                NoTools => add(&["--tools=", "--strict-mcp-config"]),
                ReadOnly => add(&["--tools=Read,Glob,Grep", "--strict-mcp-config"]),
                Configured => {}
            }
            if !model.is_empty() {
                add(&["--model", model]);
            }
            if let Some(file) = system_file {
                // The instructions for coding are only useful together with the tools for it.
                args.push(match access {
                    Configured => joined("--append-system-prompt-file", file),
                    _ => joined("--system-prompt-file", file),
                });
            }
        }
        HarnessKind::Codex => {
            add(&[
                "exec",
                "--json",
                "--ephemeral",
                "--skip-git-repo-check",
                "--color",
                "never",
            ]);
            if access != Configured {
                add(&["--sandbox", "read-only"]);
            }
            if !model.is_empty() {
                add(&["--model", model]);
            }
        }
        HarnessKind::Omp | HarnessKind::Pi => {
            add(&["-p", "--mode", "json", "--no-session"]);
            let is_omp = kind == HarnessKind::Omp;
            if is_omp {
                add(&["--no-title"]);
            }
            match (access, is_omp) {
                (NoTools, _) => add(&["--no-tools"]),
                // Here `--no-tools` means none but those listed.
                (ReadOnly, true) => add(&["--no-tools", "--tools=read,grep,glob"]),
                (ReadOnly, false) => add(&["--tools", "read,grep,find,ls", "--no-mcp"]),
                (Configured, _) => {}
            }
            if !model.is_empty() {
                add(&["--model", model]);
            }
            if let Some(file) = system_file {
                args.push("--append-system-prompt".into());
                args.push(file.into());
            }
        }
        HarnessKind::OpenCode => {
            add(&["run", "--format", "json", "--archived"]);
            if show_thinking {
                add(&["--thinking"]);
            }
            if access != Configured {
                add(&["--agent", "plan"]);
            }
            if !model.is_empty() {
                add(&["--model", model]);
            }
        }
        HarnessKind::Gemini => {
            add(&["--output-format", "stream-json", "--skip-trust"]);
            if access != Configured {
                add(&["--approval-mode", "plan"]);
            }
            if !model.is_empty() {
                add(&["--model", model]);
            }
        }
        HarnessKind::Ollama => add(&["run", model, "--nowordwrap", "--hidethinking"]),
    }
    args.extend(config.extra_args.iter().map(OsString::from));
    if kind == HarnessKind::Codex {
        // Read the prompt from the standard input.
        args.push("-".into());
    }
    args
}

/// What the two kinds of harness share.
#[derive(Clone)]
struct Runner {
    id: String,
    name: String,
    detector: Detector,
    timeouts: Timeouts,
    paths: Paths,
    /// The configured directory, or empty.
    working_dir: String,
}

impl Runner {
    fn new(
        provider: &ProviderConfig,
        working_dir: &str,
        settings: &AiSettings,
        detector: &Detector,
        paths: &Paths,
    ) -> Self {
        Self {
            id: provider.id.clone(),
            name: provider.title().to_owned(),
            detector: detector.clone(),
            timeouts: settings.timeouts(),
            paths: paths.clone(),
            working_dir: working_dir.trim().to_owned(),
        }
    }

    fn dir(&self) -> Result<PathBuf, AiError> {
        if self.working_dir.is_empty() {
            let dir = self.paths.cache_subdir(WORK_DIR);
            return dir.map_err(|error| AiError::Local(error.to_string()));
        }
        let dir = detect::expand_home(&self.working_dir);
        if dir.is_absolute() && dir.is_dir() {
            Ok(dir)
        } else {
            Err(AiError::InvalidConfig {
                provider: self.name.clone(),
                reason: format!("the working directory {} does not exist", dir.display()),
            })
        }
    }

    fn chat(
        self,
        path: PathBuf,
        args: Vec<OsString>,
        stdin: Option<String>,
        format: OutputFormat,
        // Kept until the program is done with it.
        system_file: Option<tempfile::NamedTempFile>,
    ) -> Result<ChatHandle, AiError> {
        let program = Program {
            path,
            args,
            path_var: self.detector.path_var(),
            dir: Some(self.dir()?),
            stdin,
        };
        let id = self.id.clone();
        ChatHandle::spawn(&id, move |sink, cancel| {
            let _system_file = system_file;
            let mut parser = Parser::new(format);
            let exit = process::run(program, cancel, self.timeouts, |chunk| {
                sink.send_all(parser.feed(chunk));
                parser.is_final()
            })?;
            let (events, ending) = parser.finish();
            sink.send_all(events);
            let failed = |message: String| AiError::Harness {
                harness: self.name.clone(),
                exit_code: exit.code.filter(|code| *code != 0),
                message,
            };
            match ending {
                Ending::Error(message) => Err(failed(message)),
                Ending::Answer(completion) if exit.success => Ok(completion),
                // It is cut off, or a hook failed after the answer. Better to say so.
                _ if !exit.stderr.is_empty() => Err(failed(exit.stderr.clone())),
                _ if exit.success => Err(failed("it printed no answer".to_owned())),
                _ => Err(failed("it gave no reason".to_owned())),
            }
        })
    }

    /// Run a command that lists something.
    fn output(&self, path: PathBuf, args: &[&str]) -> Result<String, AiError> {
        let program = Program {
            path,
            args: args.iter().map(OsString::from).collect(),
            path_var: self.detector.path_var(),
            dir: Some(self.dir()?),
            stdin: None,
        };
        let limit = Timeouts {
            total: Some(Duration::from_secs(30)),
            ..self.timeouts
        };
        let mut output = Vec::new();
        let exit = process::run(program, &CancelToken::default(), limit, |chunk| {
            output.extend_from_slice(chunk);
            false
        })?;
        if exit.success {
            return Ok(String::from_utf8_lossy(&output).into_owned());
        }
        Err(AiError::Harness {
            harness: self.name.clone(),
            exit_code: exit.code,
            message: exit.stderr,
        })
    }
}

/// A tool with a built-in integration.
#[derive(Clone)]
pub(crate) struct Harness {
    runner: Runner,
    model: String,
    config: HarnessConfig,
    show_thinking: bool,
}

impl Harness {
    pub(crate) fn new(
        provider: &ProviderConfig,
        config: &HarnessConfig,
        settings: &AiSettings,
        detector: &Detector,
        paths: &Paths,
    ) -> Self {
        Self {
            runner: Runner::new(provider, &config.working_dir, settings, detector, paths),
            model: provider.model.trim().to_owned(),
            config: config.clone(),
            show_thinking: settings.show_thinking,
        }
    }

    fn find(&self) -> Result<PathBuf, AiError> {
        let kind = self.config.harness;
        let program = match self.config.program.trim() {
            "" => kind.program(),
            program => program,
        };
        let found = self.runner.detector.find(program);
        found.ok_or_else(|| AiError::NotInstalled {
            program: program.to_owned(),
            hint: kind.install_hint().to_owned(),
        })
    }
}

impl Provider for Harness {
    fn id(&self) -> &str {
        &self.runner.id
    }

    fn name(&self) -> &str {
        &self.runner.name
    }

    fn default_model(&self) -> &str {
        &self.model
    }

    fn capabilities(&self) -> Capabilities {
        let kind = self.config.harness;
        Capabilities {
            max_tokens: false,
            temperature: false,
            tools: kind != HarnessKind::Ollama && self.config.tools != ToolAccess::None,
            streams_words: !matches!(kind, HarnessKind::Codex | HarnessKind::OpenCode),
        }
    }

    fn readiness(&self) -> Readiness {
        match self.find() {
            Ok(path) => Readiness::Installed(path),
            Err(error) => Readiness::NotReady(error),
        }
    }

    /// Claude Code has aliases for its models. Codex, Gemini and pi have no way to list theirs, so
    /// the list is empty.
    fn models(&self) -> Result<Vec<ModelInfo>, AiError> {
        let path = self.find()?;
        let list = |args: &[&str]| self.runner.output(path.clone(), args);
        Ok(match self.config.harness {
            HarnessKind::Claude => ["opus", "sonnet", "haiku", "fable"]
                .map(|alias| ModelInfo::new(alias, None))
                .into(),
            HarnessKind::OpenCode => list(&["models"])?
                .lines()
                .map(str::trim)
                .filter(|line| line.contains('/') && !line.contains(char::is_whitespace))
                .map(|line| ModelInfo::new(line, None))
                .collect(),
            HarnessKind::Omp => {
                let list: serde_json::Value = serde_json::from_str(&list(&["models", "--json"])?)
                    .map_err(|error| {
                    AiError::Protocol(format!("the model list is not JSON: {error}"))
                })?;
                let models = list["models"].as_array().into_iter().flatten();
                models
                    .filter_map(|model| {
                        Some(ModelInfo::new(
                            model["selector"].as_str()?,
                            model["name"].as_str(),
                        ))
                    })
                    .collect()
            }
            HarnessKind::Ollama => list(&["list"])?
                .lines()
                .skip(1)
                .filter_map(|line| line.split_whitespace().next())
                .map(|name| ModelInfo::new(name, None))
                .collect(),
            HarnessKind::Codex | HarnessKind::Gemini | HarnessKind::Pi => Vec::new(),
        })
    }

    fn chat(&self, request: ChatRequest) -> Result<ChatHandle, AiError> {
        request.validate()?;
        let path = self.find()?;
        let kind = self.config.harness;
        let model = request.model().unwrap_or(&self.model);
        if kind == HarnessKind::Ollama && model.is_empty() {
            return Err(AiError::InvalidConfig {
                provider: self.runner.name.clone(),
                reason: "no model is chosen; `ollama list` shows the installed ones".to_owned(),
            });
        }
        if model.starts_with('-') {
            return Err(AiError::InvalidRequest(format!("{model:?} is not a model")));
        }
        let system_file = match request.system().filter(|_| kind.takes_system_file()) {
            Some(system) => Some(write_temp(system)?),
            None => None,
        };
        let args = arguments(
            kind,
            &self.config,
            model,
            system_file.as_ref().map(|file| file.path()),
            self.show_thinking,
        );
        let prompt = prompt_text(&request, !kind.takes_system_file());
        let runner = self.runner.clone();
        runner.chat(path, args, Some(prompt), kind.output_format(), system_file)
    }
}

/// Write text to a private temporary file that is deleted with the returned value.
fn write_temp(text: &str) -> Result<tempfile::NamedTempFile, AiError> {
    let write = || {
        let mut file = tempfile::Builder::new()
            .prefix("rizzy-deck-")
            .suffix(".md")
            .tempfile()?;
        file.write_all(text.as_bytes())?;
        file.flush()?;
        Ok::<_, std::io::Error>(file)
    };
    write().map_err(|error| AiError::Local(format!("cannot write a temporary file: {error}")))
}

/// A command the user configured.
pub(crate) struct CustomCommand {
    runner: Runner,
    model: String,
    config: CommandConfig,
}

impl CustomCommand {
    pub(crate) fn new(
        provider: &ProviderConfig,
        config: &CommandConfig,
        settings: &AiSettings,
        detector: &Detector,
        paths: &Paths,
    ) -> Self {
        Self {
            runner: Runner::new(provider, &config.working_dir, settings, detector, paths),
            model: provider.model.trim().to_owned(),
            config: config.clone(),
        }
    }

    /// The program and the templates of its arguments.
    fn parse(&self) -> Result<(PathBuf, Vec<String>), AiError> {
        let invalid = |reason: &str| AiError::InvalidConfig {
            provider: self.runner.name.clone(),
            reason: reason.to_owned(),
        };
        let mut words = command::split(&self.config.command).map_err(|e| invalid(&e))?;
        if words.is_empty() {
            return Err(invalid("the command is empty"));
        }
        let program = words.remove(0);
        let path = self.runner.detector.find(&program);
        let path = path.ok_or_else(|| AiError::NotInstalled {
            program,
            hint: "Check the command in the provider's settings.".to_owned(),
        })?;
        Ok((path, words))
    }
}

impl Provider for CustomCommand {
    fn id(&self) -> &str {
        &self.runner.id
    }

    fn name(&self) -> &str {
        &self.runner.name
    }

    fn default_model(&self) -> &str {
        &self.model
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            max_tokens: false,
            temperature: false,
            tools: self.config.format != OutputFormat::Text,
            streams_words: true,
        }
    }

    fn readiness(&self) -> Readiness {
        match self.parse() {
            Ok((path, _)) => Readiness::Installed(path),
            Err(error) => Readiness::NotReady(error),
        }
    }

    /// Nothing is known about the command, so the list is empty.
    fn models(&self) -> Result<Vec<ModelInfo>, AiError> {
        Ok(Vec::new())
    }

    fn chat(&self, request: ChatRequest) -> Result<ChatHandle, AiError> {
        request.validate()?;
        let (path, templates) = self.parse()?;
        let has = |name: &str| templates.iter().any(|word| word.contains(name));
        let prompt = prompt_text(&request, !has("{system}"));
        let values = [
            ("prompt", prompt.as_str()),
            ("system", request.system().unwrap_or_default()),
            ("model", request.model().unwrap_or(&self.model)),
        ];
        let args = templates
            .iter()
            .map(|word| command::fill(word, &values).into())
            .collect();
        let stdin = (!has("{prompt}")).then(|| prompt.clone());
        let runner = self.runner.clone();
        runner.chat(path, args, stdin, self.config.format, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Message;

    fn config(harness: HarnessKind, tools: ToolAccess) -> HarnessConfig {
        HarnessConfig {
            harness,
            program: String::new(),
            extra_args: vec!["--extra".into()],
            tools,
            working_dir: String::new(),
        }
    }

    fn args(kind: HarnessKind, tools: ToolAccess, model: &str) -> String {
        let file = std::path::Path::new("/s.md");
        let args = arguments(kind, &config(kind, tools), model, Some(file), true);
        let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap()).collect();
        args.join(" ")
    }

    #[test]
    fn command_lines() {
        use HarnessKind::*;
        let read = ToolAccess::ReadOnly;
        assert_eq!(
            args(Claude, read, "opus"),
            "-p --output-format stream-json --include-partial-messages --verbose \
             --no-session-persistence --tools=Read,Glob,Grep --strict-mcp-config --model opus \
             --system-prompt-file=/s.md --extra"
        );
        assert!(!args(Claude, ToolAccess::Configured, "").contains("--tools"));
        assert_eq!(
            args(Codex, read, ""),
            "exec --json --ephemeral --skip-git-repo-check --color never --sandbox read-only \
             --extra -"
        );
        assert_eq!(
            args(Omp, ToolAccess::None, ""),
            "-p --mode json --no-session --no-title --no-tools --append-system-prompt /s.md --extra"
        );
        assert_eq!(
            args(OpenCode, read, "a/b"),
            "run --format json --archived --thinking --agent plan --model a/b --extra"
        );
        assert_eq!(
            args(Ollama, read, "m"),
            "run m --nowordwrap --hidethinking --extra"
        );
        for kind in HarnessKind::ALL {
            // The dangerous switches are the user's to add.
            let args = args(kind, ToolAccess::Configured, "m");
            assert!(!args.contains("yolo") && !args.contains("auto"), "{args}");
        }
    }

    #[test]
    fn conversations_become_transcripts() {
        let single = ChatRequest::ask("hi").with_system("be brief");
        assert_eq!(prompt_text(&single, false), "hi");
        assert_eq!(prompt_text(&single, true), "be brief\n\nhi");
        let chat = ChatRequest::new(vec![
            Message::user("one"),
            Message::assistant("two\n"),
            Message::user("three"),
        ]);
        assert_eq!(
            prompt_text(&chat, true),
            "This is our conversation so far:\n\n<user>\none\n</user>\n\n<assistant>\ntwo\n\
             </assistant>\n\nReply to my next message:\n\nthree"
        );
    }
}
