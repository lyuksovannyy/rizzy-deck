//! Harnesses end to end, with shell scripts in place of the real programs.
#![cfg(unix)]

use deck_ai::{
    AiError, AiSettings, BackendConfig, ChatEvent, ChatRequest, CommandConfig, Detector,
    HarnessConfig, HarnessKind, OutputFormat, ProviderConfig, Readiness, Registry, Secrets,
    ToolAccess,
};
use deck_core::paths::Paths;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

struct Setup {
    dir: tempfile::TempDir,
    registry: Registry,
}

/// Install `script` as every known program, and as a custom command.
fn setup(script: &str, command: &str, format: OutputFormat) -> Setup {
    setup_with(script, command, format, |_| {})
}

fn setup_with(
    script: &str,
    command: &str,
    format: OutputFormat,
    change: impl FnOnce(&mut AiSettings),
) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::with_root(dir.path().join("deck"));
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let names = HarnessKind::ALL.map(HarnessKind::program);
    for name in names.into_iter().chain(["custom"]) {
        let file = bin.join(name);
        // Codex is asked for its MCP servers first.
        let servers = match name {
            "codex" => {
                "case \"$*\" in *'mcp list --json'*) echo '[{\"name\":\"files\"}]'; exit;; esac\n"
            }
            _ => "",
        };
        std::fs::write(&file, format!("#!/bin/sh\n{servers}{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut providers: Vec<_> = HarnessKind::ALL
        .map(|harness| {
            let config = HarnessConfig {
                harness,
                program: String::new(),
                extra_args: Vec::new(),
                // The strictest there is.
                tools: harness.access_levels()[0],
                working_dir: String::new(),
            };
            ProviderConfig::new(harness.id(), "", BackendConfig::Harness(config)).with_model("m")
        })
        .into();
    let config = CommandConfig {
        command: command.into(),
        format,
        working_dir: String::new(),
    };
    providers.push(ProviderConfig::new(
        "custom",
        "",
        BackendConfig::Command(config),
    ));
    let mut settings = AiSettings {
        system_prompt: "Be brief.".into(),
        providers,
        ..AiSettings::default()
    };
    change(&mut settings);
    let secrets = Secrets::with_env(&paths, |_| None);
    let detector = Detector::with_dirs([bin, "/usr/bin".into(), "/bin".into()]);
    let registry = Registry::with_parts(&paths, settings, secrets, detector);
    Setup { dir, registry }
}

fn fixture(name: &str) -> String {
    let file = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    file.display().to_string()
}

#[test]
fn every_tool_answers() {
    for (kind, file, text) in [
        (HarnessKind::Claude, "claude.jsonl", "17 × 23 = 391."),
        (HarnessKind::Codex, "codex.jsonl", "17 × 23 = 391."),
        (HarnessKind::Omp, "omp.jsonl", "17 × 23 = 391."),
        (HarnessKind::Pi, "omp.jsonl", "17 × 23 = 391."),
        (HarnessKind::OpenCode, "opencode.jsonl", "17 × 23 = 391."),
        (
            HarnessKind::Gemini,
            "gemini_documented.jsonl",
            "I will read it.\n\nThe secret word is marmot.",
        ),
    ] {
        let script = format!(
            "cat > \"$0.stdin\"; echo \"$@\" > \"$0.args\"; pwd > \"$0.dir\"\n\
             echo \"$OPENCODE_CONFIG_CONTENT\" > \"$0.config\"\n\
             for a in \"$@\"; do case \"$a\" in *.md) cat \"${{a#*=}}\" > \"$0.system\";; esac; done\n\
             cat '{}'",
            fixture(file)
        );
        let setup = setup(&script, "", OutputFormat::Text);
        let chat = setup
            .registry
            .chat(Some(kind.id()), ChatRequest::ask("the question"));
        assert_eq!(chat.unwrap().wait().unwrap().text, text, "{kind:?}");
        let read = |what: &str| {
            let file = setup
                .dir
                .path()
                .join("bin")
                .join(format!("{}.{what}", kind.program()));
            std::fs::read_to_string(file).unwrap_or_default()
        };
        assert!(read("stdin").ends_with("the question"), "{kind:?}");
        assert!(
            !read("args").contains("question"),
            "the prompt is on the command line"
        );
        assert!(read("dir").contains("ai-workspace"), "{kind:?}");
        let system = read("system") + &read("stdin");
        assert_eq!(system.matches("Be brief.").count(), 1, "{kind:?}");
        match kind {
            HarnessKind::Codex => {
                let off = "-c mcp_servers={files={enabled=false}}";
                assert!(read("args").contains(off), "{}", read("args"));
            }
            HarnessKind::OpenCode => {
                assert!(read("args").contains("--agent rizzy-deck-no-tools"));
                assert!(read("config").contains(r#""permission":{"*":"deny"}"#));
            }
            _ => {}
        }
    }
}

fn set_access(settings: &mut AiSettings, access: ToolAccess) {
    for provider in &mut settings.providers {
        if let BackendConfig::Harness(own) = &mut provider.backend {
            own.tools = access;
        }
    }
}

#[test]
fn a_tool_that_cannot_be_limited_is_not_started() {
    let script = "touch \"$0.ran\"; echo ok";
    let access = |setup: &Setup, id: &str| {
        let provider = setup.registry.get(id).unwrap();
        let asked = setup.registry.chat(Some(id), ChatRequest::ask("hi"));
        (provider.readiness(), asked)
    };
    let refused = [
        ("gemini", ToolAccess::ReadOnly),
        ("gemini", ToolAccess::None),
        ("codex", ToolAccess::None),
    ];
    for (id, level) in refused {
        let setup = setup_with(script, "", OutputFormat::Text, |settings| {
            set_access(settings, level);
        });
        let (readiness, asked) = access(&setup, id);
        assert!(
            matches!(
                readiness,
                Readiness::NotReady(AiError::NotRestrictable { .. })
            ),
            "{id} {level:?}: {readiness:?}"
        );
        assert!(
            matches!(asked, Err(AiError::NotRestrictable { .. })),
            "{id}"
        );
        assert!(!setup.dir.path().join(format!("bin/{id}.ran")).exists());
    }
    let allowed = setup_with(script, "", OutputFormat::Text, |settings| {
        set_access(settings, ToolAccess::Configured);
    });
    assert!(matches!(
        access(&allowed, "gemini").0,
        Readiness::Installed(_)
    ));
}

#[test]
fn codex_is_not_limited_in_another_directory_than_its_own() {
    let script = "touch \"$0.ran\"; echo ok";
    let with = |level| {
        setup_with(script, "", OutputFormat::Text, |settings| {
            set_access(settings, level);
            for provider in &mut settings.providers {
                if let BackendConfig::Harness(own) = &mut provider.backend {
                    own.extra_args = vec!["--cd".into(), "/tmp".into()];
                }
            }
        })
    };
    let setup = with(ToolAccess::ReadOnly);
    let readiness = setup.registry.get("codex").unwrap().readiness();
    let Readiness::NotReady(AiError::InvalidConfig { reason, .. }) = readiness else {
        panic!("{readiness:?}");
    };
    assert!(reason.contains("--cd"), "{reason}");
    assert!(reason.contains("working directory"), "{reason}");
    let asked = setup.registry.chat(Some("codex"), ChatRequest::ask("hi"));
    assert!(matches!(asked, Err(AiError::InvalidConfig { .. })));
    assert!(!setup.dir.path().join("bin/codex.ran").exists());
    // Without limits it is the user's business.
    let setup = with(ToolAccess::Configured);
    let readiness = setup.registry.get("codex").unwrap().readiness();
    assert!(matches!(readiness, Readiness::Installed(_)));
}

#[test]
fn codex_is_not_asked_while_its_servers_are_unknown() {
    let setup = setup("touch \"$0.ran\"", "", OutputFormat::Text);
    let program = setup.dir.path().join("bin/codex");
    std::fs::write(
        &program,
        "#!/bin/sh\ncase \"$1\" in mcp) echo nonsense;; *) touch \"$0.ran\";; esac\n",
    )
    .unwrap();
    let chat = setup.registry.chat(Some("codex"), ChatRequest::ask("hi"));
    let error = chat.unwrap().wait().unwrap_err();
    assert!(error.to_string().contains("MCP servers"), "{error}");
    assert!(!setup.dir.path().join("bin/codex.ran").exists());
}

#[test]
fn ollama_streams_text() {
    let script = "printf 'Hel'; sleep 0.1; printf 'lo\\n\\n'";
    let setup = setup(script, "", OutputFormat::Text);
    let chat = setup
        .registry
        .chat(Some("ollama"), ChatRequest::ask("hi"))
        .unwrap();
    let events: Vec<_> = chat.events().iter().take(2).collect();
    let delta = |text: &str| ChatEvent::TextDelta(text.into());
    assert_eq!(events, [delta("Hel"), delta("lo")]);
}

#[test]
fn ollama_run_picks_a_model_that_can_chat() {
    let script = "case \"$1 $2\" in\n\
        'list ') printf 'NAME ID\\nall-minilm 1\\nlaya 2\\nqwen 3\\n';;\n\
        'show laya') printf '  Capabilities\\n    decision  \\n\\n';;\n\
        'show qwen') printf '  Capabilities\\n    completion  \\n    tools  \\n\\n';;\n\
        *) echo \"$1 $2\";;\nesac";
    let setup = setup_with(script, "", OutputFormat::Text, |settings| {
        for provider in &mut settings.providers {
            provider.model.clear();
        }
    });
    let ask = ChatRequest::ask("hi");
    let chat = setup.registry.chat(Some("ollama"), ask).unwrap();
    assert_eq!(chat.wait().unwrap().text, "run qwen");
}

#[test]
fn thinking_can_be_hidden() {
    let block = r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"D","K":"T"}}}"#;
    let delta = |kind: &str, key: &str, text: &str| {
        let line = block.replace('D', kind).replace('K', key);
        line.replace('T', text)
    };
    let claude = [
        delta("thinking_delta", "thinking", "hm"),
        delta("text_delta", "text", "answer"),
        r#"{"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn"}"#.into(),
    ]
    .join("\n");
    let codex = [
        r#"{"type":"item.completed","item":{"id":"1","type":"reasoning","text":"hm"}}"#,
        r#"{"type":"item.completed","item":{"id":"2","type":"agent_message","text":"answer"}}"#,
        r#"{"type":"turn.completed","usage":{}}"#,
    ]
    .join("\n");
    let pi = [
        r#"{"type":"message_update","assistantMessageEvent":{"type":"thinking_delta","delta":"hm"}}"#,
        r#"{"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":"answer"}}"#,
        r#"{"type":"message_end","message":{"role":"assistant","stopReason":"stop"}}"#,
    ]
    .join("\n");
    for (id, output) in [
        ("claude", &claude),
        ("codex", &codex),
        ("omp", &pi),
        ("pi", &pi),
    ] {
        for show in [true, false] {
            let script = format!("cat <<'END'\n{output}\nEND");
            let setup = setup_with(&script, "", OutputFormat::Text, |settings| {
                settings.show_thinking = show;
            });
            let chat = setup.registry.chat(Some(id), ChatRequest::ask("hi"));
            let reply = chat.unwrap().wait().unwrap();
            let thinking = if show { "hm" } else { "" };
            assert_eq!(
                (reply.text.as_str(), reply.thinking.as_str()),
                ("answer", thinking),
                "{id}"
            );
        }
    }
}

#[test]
fn custom_commands() {
    let quoted = "it's \"quoted\" $(touch /tmp/never); `id`";
    let echo = setup(
        "printf '[%s]' \"$@\"",
        "custom -m {model} 'p={prompt}'",
        OutputFormat::Text,
    );
    let request = ChatRequest::ask(quoted).with_model("x y").with_system("");
    let reply = echo
        .registry
        .chat(Some("custom"), request)
        .unwrap()
        .wait()
        .unwrap();
    assert_eq!(reply.text, format!("[-m][x y][p={quoted}]"));

    let cat = setup("cat", "custom", OutputFormat::Text);
    let chat = cat
        .registry
        .chat(Some("custom"), ChatRequest::ask("hi"))
        .unwrap();
    assert_eq!(chat.wait().unwrap().text, "Be brief.\n\nhi");

    let script = format!("cat '{}'", fixture("codex.jsonl"));
    let json = setup(&script, "custom", OutputFormat::Codex);
    let chat = json
        .registry
        .chat(Some("custom"), ChatRequest::ask("hi"))
        .unwrap();
    assert_eq!(chat.wait().unwrap().text, "17 × 23 = 391.");

    let missing = setup("", "nothing-like-this", OutputFormat::Text);
    let error = missing
        .registry
        .chat(Some("custom"), ChatRequest::ask("hi"));
    assert!(matches!(error, Err(AiError::NotInstalled { .. })));
}

#[test]
fn failures() {
    let error = |script: &str| {
        let setup = setup(script, "", OutputFormat::Text);
        let chat = setup.registry.chat(Some("claude"), ChatRequest::ask("hi"));
        match chat.unwrap().wait().unwrap_err() {
            AiError::Harness {
                exit_code, message, ..
            } => (exit_code, message),
            other => panic!("{other:?}"),
        }
    };
    let script = format!("cat '{}'; exit 1", fixture("claude_error.jsonl"));
    let (code, message) = error(&script);
    assert_eq!(code, Some(1));
    assert!(message.contains("no-such-model"));
    assert_eq!(
        error("echo 'not signed in' >&2; exit 2"),
        (Some(2), "not signed in".into())
    );
    assert_eq!(error("true"), (None, "it printed no answer".into()));
}

#[test]
fn cancelling_kills_the_program() {
    let setup = setup("printf $$; sleep 60 & wait", "custom", OutputFormat::Text);
    let chat = setup
        .registry
        .chat(Some("custom"), ChatRequest::ask("hi"))
        .unwrap();
    let ChatEvent::TextDelta(pid) = chat.events().recv_timeout(Duration::from_secs(10)).unwrap()
    else {
        panic!();
    };
    chat.cancel();
    assert!(chat.wait_stopped(Duration::from_secs(3)));
    assert_eq!(chat.wait().unwrap_err(), AiError::Cancelled);
    // `kill -0` on the negative id asks whether anything is left of the process group.
    let is_running = || {
        let status = std::process::Command::new("sh")
            .args(["-c", &format!("kill -0 -- -{pid} 2>/dev/null")])
            .status();
        status.unwrap().success()
    };
    let deadline = Instant::now() + Duration::from_secs(3);
    while is_running() {
        assert!(Instant::now() < deadline, "group {pid} still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}
