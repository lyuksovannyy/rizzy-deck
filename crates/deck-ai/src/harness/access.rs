//! What a harness may do, and how each one is held to it.
//!
//! Every tool has its own idea of permissions, and most let the user's configuration widen them. The
//! measures here were chosen so that such a configuration cannot do that, and were tried with a model
//! server that only records what it is offered (`tests/access.rs`):
//!
//! - **Claude Code**: `--tools` names what there is, and `--strict-mcp-config` leaves MCP servers out.
//!   Without a terminal it trusts every directory and runs the hooks in its `.claude/settings.json`, so
//!   `--setting-sources=user` leaves the settings of the project out. The user's own hooks still run.
//! - **omp**, **pi**: `--no-tools`, or an allowlist of reading tools without MCP servers. omp then loads
//!   no extensions either; pi leaves out those of the project with `--no-approve`. Those of pi are from
//!   its documentation.
//! - **opencode**: the built-in `plan` agent runs shell commands, and an agent's own permissions win
//!   over the general ones. So the deck brings an agent of its own that denies everything but what is
//!   listed, through `OPENCODE_CONFIG_CONTENT`. A version that ignores it fails with an unknown agent.
//!   It also loads the plugins of a project, which are programs, so the project's settings are left out.
//! - **Codex** reads files by running commands. Its sandbox keeps those from writing, but lets them read
//!   everything the user can, so the tool for them is turned off. MCP servers, connected apps, plugins,
//!   and agents with settings of their own could bring more, so they are off as well. The sandbox stays
//!   as a second barrier. Some of its tools have no switch, so "no tools" cannot be promised.
//! - **Gemini CLI**: the user's policies go before those of its plan mode, and may allow commands
//!   there. No option was found that holds against them, so it cannot be limited.
//! - **`ollama run`** has no tools.

use super::{HarnessKind, ToolAccess};
use serde_json::{Map, Value, json};

/// Where opencode reads more settings from. They go before those in files.
pub(super) const OPENCODE_CONFIG: &str = "OPENCODE_CONFIG_CONTENT";

/// How opencode is told to leave out the settings and plugins of a project, now and before 2.0.
pub(super) const OPENCODE_NO_PROJECT: [&str; 2] = [
    "OPENCODE_CONFIG_PROJECT_DISABLE",
    "OPENCODE_DISABLE_PROJECT_CONFIG",
];

/// What Codex turns off below [`ToolAccess::Configured`]: running commands, and all that could bring
/// tools or write files on its own. A version that does not know one of them does not start.
pub(super) const CODEX_DISABLED: [&str; 12] = [
    "--disable",
    "shell_tool",
    "--disable",
    "apps",
    "--disable",
    "plugins",
    "--disable",
    "multi_agent",
    "--disable",
    "multi_agent_v2",
    "--disable",
    "image_generation",
];

impl HarnessKind {
    /// The levels of access this tool can be held to, the strictest first.
    ///
    /// With any other level in the settings it is not started, see
    /// [`AiError::NotRestrictable`](crate::AiError::NotRestrictable).
    pub const fn access_levels(self) -> &'static [ToolAccess] {
        use ToolAccess::{Configured, None, ReadOnly};
        match self {
            Self::Claude | Self::Omp | Self::Pi | Self::OpenCode => &[None, ReadOnly, Configured],
            Self::Codex => &[ReadOnly, Configured],
            Self::Gemini => &[Configured],
            Self::Ollama => &[None],
        }
    }

    /// The access it really gets with this setting, or `None` if it cannot be held to it.
    pub fn effective_access(self, access: ToolAccess) -> Option<ToolAccess> {
        match self.access_levels() {
            // There is nothing to choose.
            [ToolAccess::None] => Some(ToolAccess::None),
            levels => levels.contains(&access).then_some(access),
        }
    }

    /// What the tool can do with this setting, or why it cannot be used with it. One or two sentences.
    pub fn access_note(self, access: ToolAccess) -> &'static str {
        match (self, self.effective_access(access)) {
            (_, Some(ToolAccess::None)) => "Answers without using any tools.",
            (Self::Codex, Some(ToolAccess::ReadOnly)) => {
                "Can search the web and look at image files, and change nothing. It cannot read \
                 other files, because Codex runs commands for that."
            }
            (Self::Omp, Some(ToolAccess::ReadOnly)) => {
                "Can read files and web addresses, and change nothing."
            }
            (Self::OpenCode, Some(ToolAccess::ReadOnly)) => {
                "Can read the files in its working directory, and change nothing."
            }
            (_, Some(ToolAccess::ReadOnly)) => "Can read and search files, and change nothing.",
            (_, Some(ToolAccess::Configured)) => {
                "Does what the tool's own configuration allows, without asking here. That can include \
                 running commands and changing files."
            }
            (Self::Codex, None) => {
                "Some tools of Codex cannot be turned off. Choose Read only to keep it from running \
                 commands and changing files, or Tool's settings."
            }
            (_, None) => {
                "It cannot be limited to reading: its own policies may allow commands and changes. \
                 Choose Tool's settings to use it anyway."
            }
        }
    }
}

/// The agent of opencode for a restricted level.
pub(super) fn opencode_agent(access: ToolAccess) -> Option<&'static str> {
    match access {
        ToolAccess::None => Some("rizzy-deck-no-tools"),
        ToolAccess::ReadOnly => Some("rizzy-deck-read-only"),
        ToolAccess::Configured => None,
    }
}

/// The settings that define [`opencode_agent`], added to those the variable has already.
pub(super) fn opencode_config(
    access: ToolAccess,
    existing: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(agent) = opencode_agent(access) else {
        return Ok(None);
    };
    let mut permission = Map::new();
    // The last rule that matches counts, and the map of serde_json is sorted: `*` comes first.
    permission.insert("*".to_owned(), json!("deny"));
    if access == ToolAccess::ReadOnly {
        for tool in ["glob", "grep", "read"] {
            permission.insert(tool.to_owned(), json!("allow"));
        }
    }
    let mut config = match existing.map(str::trim).filter(|text| !text.is_empty()) {
        None => Map::new(),
        Some(text) => match serde_json::from_str(text) {
            Ok(Value::Object(config)) => config,
            _ => {
                return Err(format!(
                    "the variable {OPENCODE_CONFIG} is not a JSON object"
                ));
            }
        },
    };
    let agents = config.entry("agent").or_insert_with(|| json!({}));
    let Value::Object(agents) = agents else {
        return Err(format!(
            "`agent` in the variable {OPENCODE_CONFIG} is not an object"
        ));
    };
    let own = json!({ "mode": "primary", "permission": permission });
    agents.insert(agent.to_owned(), own);
    Ok(Some(Value::Object(config).to_string()))
}

/// An argument of the user that sends Codex to another directory or server, if there is one.
///
/// The MCP servers are turned off by the names Codex lists for the deck's directory. Elsewhere there
/// can be others, and `codex mcp list` does not follow these options.
pub(super) fn codex_moves(extra: &[String]) -> Option<&str> {
    const OPTIONS: [&str; 4] = ["--cd", "--worktree", "--remote", "--cloud"];
    extra.iter().find_map(|word| {
        if word.starts_with("-C") {
            return Some("-C");
        }
        let name = word.split_once('=').map_or(word.as_str(), |(name, _)| name);
        OPTIONS.into_iter().find(|option| *option == name)
    })
}

/// The arguments of the user that decide which MCP servers Codex has.
pub(super) fn codex_config_args(extra: &[String]) -> Vec<String> {
    const OPTIONS: [&str; 4] = ["-c", "--config", "-p", "--profile"];
    let mut found = Vec::new();
    let mut words = extra.iter();
    while let Some(word) = words.next() {
        if OPTIONS.contains(&word.as_str()) {
            found.push(word.clone());
            found.extend(words.next().cloned());
        } else if OPTIONS.iter().any(|option| match option.len() {
            2 => word.starts_with(option),
            _ => word
                .strip_prefix(option)
                .is_some_and(|rest| rest.starts_with('=')),
        }) {
            found.push(word.clone());
        }
    }
    found
}

/// The names in the output of `codex mcp list --json`.
pub(super) fn codex_servers(list: &str) -> Option<Vec<String>> {
    let list: Vec<Value> = serde_json::from_str(list).ok()?;
    // One without a name would stay on, so nothing is known then.
    list.iter()
        .map(|server| server["name"].as_str().map(str::to_owned))
        .collect()
}

/// The setting that turns these MCP servers off.
///
/// One table for all of them, because Codex does not understand quotes in `mcp_servers."a.b".enabled`.
pub(super) fn codex_without(servers: &[String]) -> Option<String> {
    if servers.is_empty() {
        return None;
    }
    let bare = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let tables = servers.iter().map(|name| {
        let key = if !name.is_empty() && name.chars().all(bare) {
            name.clone()
        } else if !name.contains(|c: char| c == '\'' || c.is_control()) {
            // Without double quotes, which `cmd.exe` would need escaped.
            format!("'{name}'")
        } else {
            // JSON's strings are strings of TOML, too.
            Value::from(name.as_str()).to_string()
        };
        format!("{key}={{enabled=false}}")
    });
    Some(format!(
        "mcp_servers={{{}}}",
        tables.collect::<Vec<_>>().join(",")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use deck_core::toml;

    #[test]
    fn a_tool_is_never_shown_as_more_limited_than_it_is() {
        for kind in HarnessKind::ALL {
            for access in [
                ToolAccess::None,
                ToolAccess::ReadOnly,
                ToolAccess::Configured,
            ] {
                let note = kind.access_note(access);
                match kind.effective_access(access) {
                    Some(ToolAccess::None) => assert!(note.contains("without using"), "{note}"),
                    Some(ToolAccess::ReadOnly) => assert!(!note.contains("without using")),
                    Some(ToolAccess::Configured) => assert!(note.contains("running commands")),
                    None => assert!(note.contains("cannot"), "{note}"),
                }
            }
        }
        let codex = HarnessKind::Codex;
        assert_eq!(codex.effective_access(ToolAccess::None), None);
        let note = codex.access_note(ToolAccess::ReadOnly);
        assert!(note.contains("cannot read other files"), "{note}");
        let gemini = HarnessKind::Gemini;
        assert_eq!(gemini.effective_access(ToolAccess::ReadOnly), None);
        let ollama = HarnessKind::Ollama;
        assert_eq!(
            ollama.effective_access(ToolAccess::Configured),
            Some(ToolAccess::None)
        );
    }

    #[test]
    fn the_agent_for_opencode_denies_everything_else() {
        let read = |existing| opencode_config(ToolAccess::ReadOnly, existing);
        assert_eq!(
            read(None).unwrap().unwrap(),
            r#"{"agent":{"rizzy-deck-read-only":{"mode":"primary","permission":{"*":"deny","glob":"allow","grep":"allow","read":"allow"}}}}"#
        );
        let none = opencode_config(ToolAccess::None, None).unwrap().unwrap();
        assert!(none.contains(r#""permission":{"*":"deny"}"#), "{none}");
        assert_eq!(opencode_config(ToolAccess::Configured, Some("x")), Ok(None));

        // What the user has there stays, unless it would replace the agent.
        let own = r#"{"model":"a/b","agent":{"plan":{"mode":"all"},"rizzy-deck-read-only":{"permission":"allow"}}}"#;
        let merged: Value = serde_json::from_str(&read(Some(own)).unwrap().unwrap()).unwrap();
        assert_eq!(merged["model"], "a/b");
        assert_eq!(merged["agent"]["plan"]["mode"], "all");
        assert_eq!(
            merged["agent"]["rizzy-deck-read-only"]["permission"]["*"],
            "deny"
        );
        assert!(read(Some("{ // no")).is_err());
        assert!(read(Some(r#"{"agent":1}"#)).is_err());
    }

    #[test]
    fn servers_of_codex_are_turned_off_by_name() {
        assert_eq!(codex_without(&[]), None);
        let names = ["plain", "we ird.x", "it's\n\"", ""].map(str::to_owned);
        let table: toml::Table = toml::from_str(&codex_without(&names).unwrap()).unwrap();
        for name in &names {
            assert_eq!(table["mcp_servers"][name]["enabled"].as_bool(), Some(false));
        }
        assert_eq!(
            codex_servers(r#"[{"name":"a","enabled":true},{"name":"b"}]"#),
            Some(vec!["a".to_owned(), "b".to_owned()])
        );
        assert_eq!(codex_servers(r#"[{"title":"a"}]"#), None);
        assert_eq!(codex_servers("no"), None);
    }

    #[test]
    fn the_list_of_servers_follows_the_same_configuration() {
        let words = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
        let extra = words("--search -p work -c a=1 --config=b=2 -cc=3 --profile=y --color");
        assert_eq!(
            codex_config_args(&extra),
            words("-p work -c a=1 --config=b=2 -cc=3 --profile=y")
        );
        assert!(codex_config_args(&words("--effort low")).is_empty());
    }

    #[test]
    fn codex_is_not_sent_to_another_place() {
        let moves = |line: &str| {
            let words: Vec<_> = line.split(' ').map(str::to_owned).collect();
            codex_moves(&words).map(str::to_owned)
        };
        for (line, option) in [
            ("--search --cd /x", "--cd"),
            ("--cd=/x", "--cd"),
            ("-C /x", "-C"),
            ("-C/x", "-C"),
            ("-C=/x", "-C"),
            ("--worktree", "--worktree"),
            ("--remote ws://x", "--remote"),
            ("--cloud", "--cloud"),
        ] {
            assert_eq!(moves(line).as_deref(), Some(option), "{line}");
        }
        assert_eq!(moves("-c a=1 --color never -p work --cdx"), None);
    }
}
