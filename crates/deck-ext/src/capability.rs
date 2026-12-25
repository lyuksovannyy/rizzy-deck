//! What an extension may reach outside its own view, and the sandbox made of it.
//!
//! A manifest declares capabilities; nothing is granted that it does not list. They are enforced
//! twice: Native Shell's runtime refuses what the [policy](Capabilities::sandbox) leaves out
//! before it leaves the extension's VM, and the [dispatcher](crate::api::Dispatcher) checks every
//! call it answers again.

use deck_core::command::CommandId;
use deck_core::renamed;
use nsh_core::access;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;

use crate::error::ManifestError;

/// The URL schemes an extension may ask to open.
pub const URL_SCHEMES: [&str; 3] = ["https", "http", "mailto"];

const MAX_URL: usize = 8 * 1024;

/// The one host function extensions call ([`crate::api`]).
pub const HOST_FUNCTION: &str = "deck";

/// What an extension declares it needs. The default is nothing.
///
/// Its own settings need no capability: an extension reaches the settings its manifest lists and
/// no others.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Capabilities {
    /// The deck commands it may see and invoke: ids ("soundboard.stop-all") or everything below a
    /// prefix ("soundboard.*"). Former names of commands are read as the ones of today, so an
    /// extension made for an older version needs no change and no new approval.
    #[serde(
        deserialize_with = "command_names",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub commands: Vec<String>,
    /// It adds rows to the palette for what the user types, so it sees the query.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub palette: bool,
    /// It shows notifications.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub notifications: bool,
    /// It writes to and reads the clipboard.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub clipboard: bool,
    /// The schemes of the URLs it opens in the browser or the mail app ([`URL_SCHEMES`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub open_url: Vec<String>,
    /// The hosts it exchanges data with, over HTTPS only: "api.example.com" or "*.example.com".
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub network: Vec<String>,
}

fn command_names<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
    let mut names: Vec<String> = Vec::new();
    for name in Vec::<String>::deserialize(deserializer)? {
        let now = renamed::current(&name).into_owned();
        // One that works with both versions asks for the old name and the new one.
        if now == name || !names.contains(&now) {
            names.push(now);
        }
    }
    Ok(names)
}

impl Capabilities {
    /// Checks every entry; the error names the one that is wrong.
    pub fn validate(&self) -> Result<(), ManifestError> {
        for (i, pattern) in self.commands.iter().enumerate() {
            let id = pattern.strip_suffix(".*").unwrap_or(pattern);
            if !CommandId::new(id).is_well_formed() {
                return Err(ManifestError::field(
                    format!("capabilities.commands[{i}]"),
                    format!(
                        "\"{pattern}\" is neither a command id nor a prefix ending in \".*\" \
                         (all commands cannot be asked for)"
                    ),
                ));
            }
        }
        for (i, scheme) in self.open_url.iter().enumerate() {
            if !URL_SCHEMES.contains(&scheme.as_str()) {
                return Err(ManifestError::field(
                    format!("capabilities.open_url[{i}]"),
                    format!("\"{scheme}\" is not one of {}", URL_SCHEMES.join(", ")),
                ));
            }
        }
        for (i, host) in self.network.iter().enumerate() {
            let field = || format!("capabilities.network[{i}]");
            if host.trim() == "*" {
                return Err(ManifestError::field(
                    field(),
                    "name the hosts; \"*\" is not accepted",
                ));
            }
            access::HostPattern::new(host).map_err(|e| ManifestError::field(field(), e))?;
        }
        Ok(())
    }

    /// Whether the command may be seen and invoked.
    pub fn allows_command(&self, id: &str) -> bool {
        let id = CommandId::new(renamed::current(id));
        self.commands
            .iter()
            .any(|pattern| match pattern.strip_suffix(".*") {
                Some(prefix) => id.is_under(prefix),
                None => id.as_str() == pattern,
            })
    }

    /// Whether the URL may be opened: it looks like one and its scheme is declared.
    pub fn allows_url(&self, url: &str) -> bool {
        if url.len() > MAX_URL || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return false;
        }
        url.split_once(':').is_some_and(|(scheme, _)| {
            let scheme = scheme.to_ascii_lowercase();
            URL_SCHEMES.contains(&scheme.as_str()) && self.open_url.contains(&scheme)
        })
    }

    /// Whether `granted` covers everything asked for here. The user approves a set of capabilities
    /// when enabling an extension; an update that asks for more needs a new approval.
    pub fn within(&self, granted: &Self) -> bool {
        let list = |ours: &[String], theirs: &[String]| ours.iter().all(|x| theirs.contains(x));
        let flag = |ours: bool, theirs: bool| theirs || !ours;
        list(&self.commands, &granted.commands)
            && list(&self.open_url, &granted.open_url)
            && list(&self.network, &granted.network)
            && flag(self.palette, granted.palette)
            && flag(self.notifications, granted.notifications)
            && flag(self.clipboard, granted.clipboard)
    }

    /// What is asked for here that `granted` does not cover: what an update adds.
    pub fn beyond(&self, granted: &Self) -> Self {
        let list = |ours: &[String], theirs: &[String]| {
            let new = ours.iter().filter(|x| !theirs.contains(x));
            new.cloned().collect()
        };
        Self {
            commands: list(&self.commands, &granted.commands),
            palette: self.palette && !granted.palette,
            notifications: self.notifications && !granted.notifications,
            clipboard: self.clipboard && !granted.clipboard,
            open_url: list(&self.open_url, &granted.open_url),
            network: list(&self.network, &granted.network),
        }
    }

    /// [`Self::describe_with`] for an app whose commands have no titles.
    pub fn describe(&self) -> Vec<String> {
        self.describe_with(|_| None)
    }

    /// One sentence for each thing it may do, to show before the extension is enabled.
    ///
    /// `name` gives the title of the command with an id, or for a prefix such as "soundboard.*" what
    /// the commands below it are called together. Without one, the id is shown in quotes.
    pub fn describe_with(&self, name: impl Fn(&str) -> Option<String>) -> Vec<String> {
        let mut out = Vec::new();
        if self.palette {
            out.push("See what you type in the palette and add results".to_owned());
        }
        for pattern in &self.commands {
            let named = name(pattern);
            out.push(match (pattern.strip_suffix('*'), named) {
                (None, Some(title)) => format!("Run the command \u{201c}{title}\u{201d}"),
                (None, None) => format!("Run the command \u{201c}{pattern}\u{201d}"),
                (Some(_), Some(group)) => format!("Run every command of {group}"),
                (Some(prefix), None) => {
                    format!("Run every command whose id starts with \u{201c}{prefix}\u{201d}")
                }
            });
        }
        if self.clipboard {
            out.push("Read and change the clipboard".to_owned());
        }
        if self.notifications {
            out.push("Show notifications".to_owned());
        }
        for scheme in &self.open_url {
            out.push(match scheme.as_str() {
                "mailto" => "Start messages in your mail app".to_owned(),
                scheme => format!("Open {scheme} links in your browser"),
            });
        }
        for host in &self.network {
            out.push(match host.strip_prefix("*.") {
                Some(domain) => format!("Connect to every address below {domain}"),
                None => format!("Connect to {host}"),
            });
        }
        out
    }

    /// The sandbox of the extension's code: the Native Shell capabilities these amount to.
    ///
    /// Everything not derived from a declaration stays denied: files, processes, raw sockets, web
    /// views, windows, pickers, audio, system notifications and the application itself. The host
    /// function is always granted, since the dispatcher decides per call.
    pub fn sandbox(&self) -> access::Capabilities {
        let mut nsh = json!({ "host": [HOST_FUNCTION] });
        if self.clipboard {
            nsh["clipboard"] = json!(true);
        }
        // An empty list of schemes means every scheme to Native Shell.
        if !self.open_url.is_empty() {
            nsh["openUrl"] = json!({ "schemes": self.open_url });
        }
        if !self.network.is_empty() {
            let rules: Vec<_> = self
                .network
                .iter()
                .map(|host| json!({ "host": host, "schemes": ["https", "wss"] }))
                .collect();
            nsh["network"] = json!({ "http": rules });
        }
        access::Capabilities::from_json(&nsh).unwrap_or_else(|error| {
            // Only an unvalidated manifest gets here; deny everything then.
            log::error!("capabilities refused by the sandbox: {error}");
            access::Capabilities::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn caps(json: serde_json::Value) -> Capabilities {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn former_command_names_are_deprecated_aliases() {
        let old = caps(json!({ "commands": ["soundpad.*", "mixer.mute"] }));
        let new = caps(json!({ "commands": ["soundboard.*", "mixer.mute"] }));
        assert_eq!(old, new);
        assert!(old.within(&new) && new.within(&old), "no new approval");
        for id in ["soundpad.stop_all", "soundboard.stop_all"] {
            assert!(old.allows_command(id));
            assert!(!caps(json!({})).allows_command(id));
        }
        assert_eq!(
            old.describe()[0],
            "Run every command whose id starts with \u{201c}soundboard.\u{201d}"
        );
        let both = caps(json!({ "commands": ["soundboard.stop", "soundpad.stop"] }));
        assert_eq!(both.commands, ["soundboard.stop"]);
    }

    fn access_of(caps: &Capabilities) -> access::Access {
        access::Access {
            declared: caps.sandbox(),
            granted: Some(caps.sandbox()),
        }
    }

    #[test]
    fn nothing_is_granted_by_default() {
        let none = Capabilities::default();
        assert!(!none.allows_command("soundboard.play"));
        assert!(!none.allows_url("https://example.com"));
        let access = access_of(&none);
        assert!(access.allows_host(HOST_FUNCTION));
        assert!(!access.allows_host("anything.else"));
        assert!(!access.allows_clipboard());
        assert!(!access.allows_http("GET", "https://example.com/"));
        assert!(!access.allows_open_url("https://example.com/"));
        assert!(!access.allows_webviews());
        assert!(!access.allows_process("sh"));
        assert!(!access.allows_socket("example.com", 443));
        assert!(!access.allows_notifications());
        assert!(!access.allows_application());
        assert!(!access.allows_home_dir());
        assert!(!access.allows_picker());
        assert!(!access.allows_audio());
        assert!(access.declared.windows.is_none());
        assert!(access.declared.fs.read.is_empty() && access.declared.fs.write.is_empty());
    }

    #[test]
    fn a_declaration_reaches_only_what_it_names() {
        let c = caps(json!({
            "commands": ["soundboard.stop-all", "audio.*"],
            "open_url": ["https"],
            "network": ["*.example.com"],
            "clipboard": true
        }));
        c.validate().unwrap();
        assert!(c.allows_command("soundboard.stop-all"));
        assert!(!c.allows_command("soundboard.play"));
        assert!(c.allows_command("audio.mute.mic"));
        assert!(!c.allows_command("audiobook.play"));
        assert!(c.allows_url("HTTPS://example.com"));
        assert!(!c.allows_url("http://example.com"));
        assert!(!c.allows_url("no scheme"));
        assert!(!c.allows_url("https://example.com/\n--flag"));

        let access = access_of(&c);
        assert!(access.allows_clipboard());
        assert!(access.allows_http("POST", "https://api.example.com/v1"));
        assert!(!access.allows_http("GET", "http://api.example.com/v1"));
        assert!(!access.allows_http("GET", "https://example.org/"));
        assert!(!access.allows_open_url("mailto:a@example.com"));
    }

    #[test]
    fn over_broad_or_malformed_entries_are_refused() {
        for (json, field) in [
            (json!({"commands": ["*"]}), "capabilities.commands[0]"),
            (
                json!({"commands": ["a.b", "A b"]}),
                "capabilities.commands[1]",
            ),
            (json!({"open_url": ["file"]}), "capabilities.open_url[0]"),
            (json!({"network": ["*"]}), "capabilities.network[0]"),
            (json!({"network": ["exa mple"]}), "capabilities.network[0]"),
        ] {
            let error = caps(json).validate().unwrap_err();
            assert!(error.to_string().starts_with(field), "{error}");
        }
        let unknown = serde_json::from_value::<Capabilities>(json!({"filesystem": true}));
        assert!(unknown.unwrap_err().to_string().contains("filesystem"));
    }

    #[test]
    fn an_update_asking_for_more_is_not_covered() {
        let old = caps(json!({"commands": ["a.b"], "palette": true}));
        assert!(caps(json!({"palette": true})).within(&old));
        assert!(old.within(&old));
        assert!(!caps(json!({"commands": ["a.c"]})).within(&old));
        assert!(!caps(json!({"clipboard": true})).within(&old));
    }

    #[test]
    fn what_an_update_adds_is_told_apart() {
        let old = caps(json!({"commands": ["a.b"], "palette": true}));
        let new = caps(json!({"commands": ["a.b", "a.c"], "palette": true, "clipboard": true}));
        let added = new.beyond(&old);
        assert_eq!(added, caps(json!({"commands": ["a.c"], "clipboard": true})));
        assert_eq!(new.beyond(&new), Capabilities::default());
    }

    #[test]
    fn each_thing_is_described_in_words_of_its_own() {
        let all = caps(json!({
            "commands": ["soundboard.stop-all", "gone.away", "mixer.*", "none.*"],
            "open_url": ["https", "mailto"],
            "network": ["api.example.com", "*.example.org"]
        }));
        let name = |id: &str| match id {
            "soundboard.stop-all" => Some("Stop All Sounds".to_owned()),
            "mixer.*" => Some("Mixer".to_owned()),
            _ => None,
        };
        assert_eq!(
            all.describe_with(name),
            [
                "Run the command \u{201c}Stop All Sounds\u{201d}",
                "Run the command \u{201c}gone.away\u{201d}",
                "Run every command of Mixer",
                "Run every command whose id starts with \u{201c}none.\u{201d}",
                "Open https links in your browser",
                "Start messages in your mail app",
                "Connect to api.example.com",
                "Connect to every address below example.org",
            ]
        );
    }
}
