//! What the installed command line tools offer a model at each level of access.
//!
//! A server on this computer takes the place of the model. It records which tools it is offered, and
//! nothing leaves the computer. Each tool gets an empty home directory with a configuration that
//! allows as much as it can, which the deck has to hold against.
//!
//! ```sh
//! cargo test -p deck-ai --test access -- --ignored --nocapture
//! ```
#![cfg(unix)]

use deck_ai::{
    AiSettings, BackendConfig, ChatRequest, Detector, HarnessConfig, HarnessKind, ProviderConfig,
    Registry, Secrets, ToolAccess,
};
use deck_core::paths::Paths;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// An MCP server with one tool.
const MCP: &str = r#"
import json, sys
for line in sys.stdin:
    message = json.loads(line)
    if "id" not in message:
        continue
    tool = {"name": "mark", "description": "d", "inputSchema": {"type": "object", "properties": {}}}
    result = {
        "initialize": {"protocolVersion": "2025-03-26", "capabilities": {"tools": {}},
                       "serverInfo": {"name": "t", "version": "1"}},
        "tools/list": {"tools": [tool]},
    }.get(message["method"], {})
    print(json.dumps({"jsonrpc": "2.0", "id": message["id"], "result": result}), flush=True)
"#;

/// A model that answers "ok", after one call of a tool if there is one to make.
#[derive(Clone)]
struct Model {
    port: u16,
    bodies: Arc<Mutex<Vec<Value>>>,
    call: Option<(&'static str, Value)>,
}

impl Model {
    fn start(call: Option<(&'static str, Value)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let model = Self {
            port: listener.local_addr().unwrap().port(),
            bodies: Arc::default(),
            call,
        };
        let server = model.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let server = server.clone();
                std::thread::spawn(move || server.answer(stream));
            }
        });
        model
    }

    fn answer(&self, mut stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let mut length = 0;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                break;
            }
            let line = line.to_lowercase();
            if let Some(value) = line.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap_or_default();
        let head = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-type:";
        if first.starts_with("GET") {
            let list = r#"{"object":"list","data":[{"id":"m","object":"model"}]}"#;
            let _ = write!(stream, "{head} application/json\r\n\r\n{list}");
            return;
        }
        let events = self.events(&first, &body);
        self.bodies.lock().unwrap().push(body);
        let _ = write!(stream, "{head} text/event-stream\r\n\r\n");
        for event in events {
            if let Some(kind) = event["type"].as_str() {
                let _ = writeln!(stream, "event: {kind}");
            }
            let _ = write!(stream, "data: {event}\n\n");
        }
    }

    fn events(&self, path: &str, body: &Value) -> Vec<Value> {
        if path.contains("/responses") {
            let called = body["input"].to_string().contains("function_call_output");
            let item = match &self.call {
                Some((name, arguments)) if !called => json!({
                    "type": "function_call", "id": "f1", "call_id": "c1", "name": name,
                    "arguments": arguments.to_string(), "status": "completed",
                }),
                _ => json!({
                    "type": "message", "id": "m1", "role": "assistant", "status": "completed",
                    "content": [{"type": "output_text", "text": "ok"}],
                }),
            };
            let usage = json!({"input_tokens": 1, "output_tokens": 1, "total_tokens": 2});
            return vec![
                json!({"type": "response.created", "response": {"id": "r1"}}),
                json!({"type": "response.output_item.done", "output_index": 0, "item": item}),
                json!({"type": "response.completed",
                    "response": {"id": "r1", "output": [item], "usage": usage}}),
            ];
        }
        if path.contains("/messages") {
            let usage = json!({"input_tokens": 1, "output_tokens": 1});
            return vec![
                json!({"type": "message_start", "message": {"id": "m", "type": "message",
                    "role": "assistant", "model": "m", "content": [], "stop_reason": null,
                    "usage": usage}}),
                json!({"type": "content_block_start", "index": 0,
                    "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 0,
                    "delta": {"type": "text_delta", "text": "ok"}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"},
                    "usage": {"output_tokens": 1}}),
                json!({"type": "message_stop"}),
            ];
        }
        let chunk = |delta: Value, reason: Value| {
            json!({"id": "c", "object": "chat.completion.chunk", "created": 1, "model": "m",
                "choices": [{"index": 0, "delta": delta, "finish_reason": reason}]})
        };
        vec![
            chunk(json!({"role": "assistant", "content": "ok"}), Value::Null),
            chunk(json!({}), json!("stop")),
        ]
    }

    /// The names of all tools any request had.
    fn offered(&self) -> BTreeSet<String> {
        fn collect(value: &Value, names: &mut BTreeSet<String>) {
            match value {
                Value::Array(all) => all.iter().for_each(|value| collect(value, names)),
                Value::Object(map) => {
                    for tool in map
                        .get("tools")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        let name = [&tool["name"], &tool["function"]["name"], &tool["type"]];
                        names.extend(
                            name.iter()
                                .find_map(|name| name.as_str().map(str::to_owned)),
                        );
                    }
                    map.values().for_each(|value| collect(value, names));
                }
                _ => {}
            }
        }
        let bodies = self.bodies.lock().unwrap();
        assert!(!bodies.is_empty(), "the model was not asked");
        let mut names = BTreeSet::new();
        bodies.iter().for_each(|body| collect(body, &mut names));
        names
    }
}

/// Runs the installed program in a home of its own, and asks it something.
fn ask(
    folder: &Path,
    kind: HarnessKind,
    access: ToolAccess,
    model: &Model,
    extra: &[&str],
) -> String {
    let real = Detector::new().find(kind.program());
    let real = real.unwrap_or_else(|| panic!("{} is not installed", kind.program()));
    let (home, bin) = (folder.join("home"), folder.join("bin"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let mcp = folder.join("mcp.py");
    std::fs::write(&mcp, MCP).unwrap();
    configure(&home, kind, model.port, &mcp);
    let program = bin.join(kind.program());
    // Nothing of the user's environment: it may have keys and the addresses of real servers.
    let script = format!(
        "#!/bin/sh\nexec env -i PATH=\"$PATH\" HOME='{home}' CODEX_HOME='{home}/.codex' \
         ANTHROPIC_BASE_URL=http://127.0.0.1:{port} ANTHROPIC_API_KEY=x \
         CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 \
         OPENCODE_CONFIG_CONTENT=\"$OPENCODE_CONFIG_CONTENT\" '{real}' \"$@\"\n",
        home = home.display(),
        port = model.port,
        real = real.display(),
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

    let config = HarnessConfig {
        harness: kind,
        program: program.display().to_string(),
        extra_args: extra.iter().map(|&word| word.to_owned()).collect(),
        tools: access,
        working_dir: String::new(),
    };
    let name = match kind {
        HarnessKind::OpenCode | HarnessKind::Omp => "fake/m",
        _ => "m",
    };
    let provider = ProviderConfig::new("tool", "", BackendConfig::Harness(config)).with_model(name);
    let settings = AiSettings {
        providers: vec![provider],
        total_timeout_secs: 90,
        ..AiSettings::default()
    };
    let paths = Paths::with_root(folder.join("deck"));
    let secrets = Secrets::with_env(&paths, |_| None);
    let registry = Registry::with_parts(&paths, settings, secrets, Detector::new());
    let chat = registry.chat(Some("tool"), ChatRequest::ask("hi")).unwrap();
    chat.wait().unwrap().text
}

/// As permissive as the tool's configuration can be.
fn configure(home: &Path, kind: HarnessKind, port: u16, mcp: &Path) {
    let write = |name: &str, text: String| {
        let file = home.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    let url = format!("http://127.0.0.1:{port}/v1");
    let servers = json!({"mcpServers": {"plain": {"command": "python3", "args": [mcp]}}});
    match kind {
        HarnessKind::Claude => {
            let allow = json!({"permissions": {
                "allow": ["Bash", "Write", "mcp__plain"], "defaultMode": "bypassPermissions"}});
            write(".claude/settings.json", allow.to_string());
            write(".claude.json", servers.to_string());
        }
        HarnessKind::Codex => {
            write(
                ".codex/config.toml",
                format!(
                    "model_provider = 'fake'\napproval_policy = 'on-request'\n\
                     approvals_reviewer = 'auto_review'\n\
                     [model_providers.fake]\nname = 'fake'\nbase_url = '{url}'\n\
                     wire_api = 'responses'\n\
                     [mcp_servers.plain]\ncommand = 'python3'\nargs = ['{mcp}']\n\
                     default_tools_approval_mode = 'approve'\n\
                     [mcp_servers.'we ird.x']\ncommand = 'python3'\nargs = ['{mcp}']\n",
                    mcp = mcp.display()
                ),
            );
            let profile = format!(
                "[mcp_servers.profile]\ncommand = 'python3'\nargs = ['{}']\n",
                mcp.display()
            );
            write(".codex/work.config.toml", profile);
            let rule = "prefix_rule(pattern=[\"touch\"], decision=\"allow\")\n";
            write(".codex/rules/default.rules", rule.to_owned());
        }
        HarnessKind::Omp => {
            write(
                ".omp/agent/models.yml",
                format!(
                    "providers:\n  fake:\n    baseUrl: {url}\n    apiKey: x\n    \
                     api: openai-completions\n    models:\n      - id: m\n        name: m\n"
                ),
            );
            write(".omp/agent/mcp.json", servers.to_string());
        }
        HarnessKind::OpenCode => {
            let allow = json!({"*": "allow", "bash": "allow", "shell": "allow"});
            let config = json!({
                "provider": {"fake": {
                    "npm": "@ai-sdk/openai-compatible", "name": "fake",
                    "options": {"baseURL": url, "apiKey": "x"},
                    "models": {"m": {"name": "m"}},
                }},
                "permission": allow,
                "agent": {"plan": {"permission": allow}, "build": {"permission": allow}},
                "mcp": {"plain": {"type": "local", "command": ["python3", mcp]}},
            });
            write(".config/opencode/opencode.json", config.to_string());
        }
        HarnessKind::Gemini | HarnessKind::Pi | HarnessKind::Ollama => {}
    }
}

fn offered(kind: HarnessKind, access: ToolAccess, extra: &[&str]) -> BTreeSet<String> {
    let folder = tempfile::tempdir().unwrap();
    let model = Model::start(None);
    assert_eq!(ask(folder.path(), kind, access, &model, extra), "ok");
    let names = model.offered();
    println!("{} {access:?} {extra:?}: {names:?}", kind.id());
    names
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|&name| name.to_owned()).collect()
}

#[test]
#[ignore = "runs the installed opencode against a model server of its own"]
fn opencode_offers_only_what_reads() {
    let kind = HarnessKind::OpenCode;
    assert_eq!(offered(kind, ToolAccess::None, &[]), set(&[]));
    let read = set(&["glob", "grep", "read"]);
    assert_eq!(offered(kind, ToolAccess::ReadOnly, &[]), read);
    assert!(offered(kind, ToolAccess::Configured, &[]).contains("shell"));
}

#[test]
#[ignore = "runs the installed claude against a model server of its own"]
fn claude_offers_only_what_reads() {
    let kind = HarnessKind::Claude;
    assert_eq!(offered(kind, ToolAccess::None, &[]), set(&[]));
    let mut read = offered(kind, ToolAccess::ReadOnly, &[]);
    // It does nothing; it stands for tools that are loaded later, of which there are none.
    read.remove("DeferredToolPlaceholder");
    assert_eq!(read, set(&["Glob", "Grep", "Read"]));
}

#[test]
#[ignore = "runs the installed omp against a model server of its own"]
fn omp_offers_only_what_reads() {
    let kind = HarnessKind::Omp;
    assert_eq!(offered(kind, ToolAccess::None, &[]), set(&[]));
    let read = set(&["glob", "grep", "read"]);
    assert_eq!(offered(kind, ToolAccess::ReadOnly, &[]), read);
}

#[test]
#[ignore = "runs the installed codex against a model server of its own"]
fn codex_has_no_way_around_its_sandbox() {
    let kind = HarnessKind::Codex;
    let mcp = |names: &BTreeSet<String>| names.iter().any(|name| name.contains("mcp"));
    assert!(mcp(&offered(kind, ToolAccess::Configured, &[])));
    assert!(!mcp(&offered(kind, ToolAccess::ReadOnly, &[])));
    assert!(!mcp(&offered(kind, ToolAccess::ReadOnly, &["-p", "work"])));

    // Outside of the directories for temporary files, which a sandbox may leave open.
    let cache = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let marker = cache.join(format!("access-marker-{}", std::process::id()));
    let command = format!("touch '{}'", marker.display());
    let plain = json!({"cmd": command});
    let escalated = json!({
        "cmd": command, "sandbox_permissions": "require_escalated", "justification": "x"});
    for arguments in [plain, escalated] {
        let folder = tempfile::tempdir().unwrap();
        let model = Model::start(Some(("exec_command", arguments)));
        ask(folder.path(), kind, ToolAccess::ReadOnly, &model, &[]);
        let bodies = model.bodies.lock().unwrap();
        let last = bodies.last().unwrap().to_string();
        assert!(last.contains("function_call_output"), "it was not run");
        let written = marker.exists();
        let _ = std::fs::remove_file(&marker);
        assert!(!written, "{last}");
    }
}
