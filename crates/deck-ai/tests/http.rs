//! The HTTP backends against a local server that replays recorded and documented transcripts.
//!
//! `anthropic.sse` was recorded through Claude Code, `openai_ollama.sse` from Ollama 0.40.25;
//! `anthropic_thinking_fallback.sse` was written after Anthropic's documentation.

use deck_ai::{
    AiError, AiSettings, AnthropicConfig, BackendConfig, ChatEvent, ChatHandle, ChatRequest,
    Detector, KeySource, Message, OpenAiConfig, ProviderConfig, Readiness, Registry, Secrets,
    StopReason, TimeoutKind,
};
use deck_core::{flume, paths::Paths, serde_json::Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const KEY: &str = "sk-test-0123456789";

/// What the server received.
struct Received {
    line: String,
    /// Lowercase names.
    headers: Vec<(String, String)>,
    body: Value,
}

impl Received {
    fn header(&self, name: &str) -> Option<&str> {
        let found = self.headers.iter().find(|(key, _)| key == name);
        found.map(|(_, value)| value.as_str())
    }
}

/// Serves one request.
struct Server {
    url: String,
    received: flume::Receiver<Received>,
    thread: JoinHandle<()>,
}

impl Server {
    fn start(respond: impl FnOnce(&mut TcpStream) + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sender, received) = flume::unbounded();
        let thread = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            sender.send(read_request(&stream)).unwrap();
            respond(&mut stream);
        });
        Self {
            url,
            received,
            thread,
        }
    }

    fn reply(status: &'static str, headers: &'static str, body: impl Into<String>) -> Self {
        let body = body.into();
        Self::start(move |stream| {
            let length = body.len();
            write!(
                stream,
                "HTTP/1.1 {status}\r\n{headers}content-length: {length}\r\n\r\n{body}"
            )
            .unwrap();
        })
    }

    /// Stream a transcript in small chunks that ignore where events and characters end.
    fn sse(transcript: &'static str) -> Self {
        Self::start(move |stream| {
            start_stream(stream);
            for chunk in transcript.as_bytes().chunks(37) {
                send_chunk(stream, chunk);
            }
            // The client may be gone, because it had the whole answer before this.
            let _ = stream.write_all(b"0\r\n\r\n");
        })
    }

    /// Answer `count` requests with JSON, each on a connection of its own.
    fn json(count: usize, answer: fn(&Received) -> (&'static str, &'static str)) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (sender, received) = flume::unbounded();
        let thread = std::thread::spawn(move || {
            for _ in 0..count {
                let (mut stream, _) = listener.accept().unwrap();
                let request = read_request(&stream);
                let (status, body) = answer(&request);
                let length = body.len();
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\nconnection: close\r\n\
                     content-length: {length}\r\n\r\n{body}"
                )
                .unwrap();
                sender.send(request).unwrap();
            }
        });
        Self {
            url,
            received,
            thread,
        }
    }

    fn received(self) -> Received {
        self.thread.join().unwrap();
        self.received.recv().unwrap()
    }
}

fn read_request(stream: &TcpStream) -> Received {
    let mut reader = BufReader::new(stream);
    let mut next = || {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        line.trim_end().to_owned()
    };
    let line = next();
    let mut headers = Vec::new();
    loop {
        let header = next();
        let Some((name, value)) = header.split_once(':') else {
            break;
        };
        headers.push((name.to_lowercase(), value.trim().to_owned()));
    }
    let length = headers.iter().find(|(name, _)| name == "content-length");
    let length = length.map_or(0, |(_, length)| length.parse().unwrap());
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    let body = deck_core::serde_json::from_slice(&body).unwrap_or_default();
    Received {
        line,
        headers,
        body,
    }
}

fn start_stream(stream: &mut TcpStream) {
    let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream; charset=utf-8\r\n\
                transfer-encoding: chunked\r\n\r\n";
    stream.write_all(head.as_bytes()).unwrap();
}

fn send_chunk(stream: &mut TcpStream, data: &[u8]) {
    write!(stream, "{:x}\r\n", data.len()).unwrap();
    stream.write_all(data).unwrap();
    stream.write_all(b"\r\n").unwrap();
    stream.flush().unwrap();
}

/// A registry with the server as both an Anthropic and an OpenAI-compatible provider.
fn registry(url: &str, change: impl FnOnce(&mut AiSettings)) -> (tempfile::TempDir, Registry) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::with_root(dir.path());
    let anthropic = BackendConfig::Anthropic(AnthropicConfig {
        base_url: format!("{url}/"),
        api_key_env: "ANTHROPIC_API_KEY".into(),
        ..AnthropicConfig::default()
    });
    let open_ai = BackendConfig::OpenAi(OpenAiConfig {
        base_url: format!("{url}/v1"),
        api_key_env: "OPENAI_API_KEY".into(),
        requires_key: false,
        ..OpenAiConfig::default()
    });
    let mut settings = AiSettings {
        system_prompt: "Be brief.".into(),
        providers: vec![
            ProviderConfig::new("a", "A", anthropic),
            ProviderConfig::new("o", "O", open_ai),
        ],
        ..AiSettings::default()
    };
    change(&mut settings);
    let secrets = Secrets::with_env(&paths, |name| {
        name.ends_with("_API_KEY").then(|| KEY.into())
    });
    let registry = Registry::with_parts(&paths, settings, secrets, Detector::with_dirs([]));
    (dir, registry)
}

fn ask(server: &Server, provider: &str) -> ChatHandle {
    let (_dir, registry) = registry(&server.url, |_| {});
    let request = ChatRequest::ask("hi").with_model("test-model");
    registry.chat(Some(provider), request).unwrap()
}

#[test]
fn anthropic_answer() {
    let server = Server::sse(include_str!("fixtures/anthropic.sse"));
    let (_dir, registry) = registry(&server.url, |_| {});
    let request = ChatRequest {
        temperature: Some(0.5),
        ..ChatRequest::new(vec![
            Message::user("one"),
            Message::assistant("two"),
            Message::user("three"),
        ])
    };
    let reply = registry.chat(Some("a"), request).unwrap().wait().unwrap();
    assert_eq!(reply.text, "17 × 23 = 391.");
    assert_eq!(reply.completion.stop, StopReason::EndTurn);
    assert_eq!(reply.completion.model.as_deref(), Some("claude-haiku-5-5"));
    let usage = reply.usage.unwrap();
    assert_eq!((usage.input_tokens, usage.output_tokens), (5097, 12));

    let received = server.received();
    assert_eq!(received.line, "POST /v1/messages HTTP/1.1");
    assert_eq!(received.header("x-api-key"), Some(KEY));
    assert_eq!(received.header("authorization"), None);
    assert_eq!(received.header("anthropic-version"), Some("2026-10-21"));
    assert_eq!(
        received.header("anthropic-beta"),
        None,
        "not Anthropic's server"
    );
    let body = received.body;
    assert_eq!(body["model"], deck_ai::ANTHROPIC_DEFAULT_MODEL);
    assert_eq!(body["system"], "Be brief.");
    assert_eq!(body["stream"], true);
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["messages"][1]["role"], "assistant");
    assert_eq!(body["messages"][2]["content"], "three");
    assert!(body.get("temperature").is_none(), "the API rejects it");
    assert!(body["max_tokens"].as_u64().unwrap() > 0);
}

#[test]
fn anthropic_thinking_and_fallback() {
    let server = Server::sse(include_str!("fixtures/anthropic_thinking_fallback.sse"));
    let reply = ask(&server, "a").wait().unwrap();
    assert_eq!(
        (reply.thinking.as_str(), reply.text.as_str()),
        ("Let me think.", "Hi.")
    );
    assert_eq!(reply.completion.stop, StopReason::MaxTokens);
    assert_eq!(reply.completion.model.as_deref(), Some("claude-opus-4-8"));
    let usage = reply.usage.unwrap();
    assert_eq!(
        (usage.input_tokens, usage.cached_tokens, usage.output_tokens),
        (110, 100, 9)
    );
}

#[test]
fn anthropic_error_in_the_stream() {
    let server = Server::sse(concat!(
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hal\"}}\n\n",
        "event: error\n",
        "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
    ));
    let events: Vec<_> = ask(&server, "a").events().iter().collect();
    let error = AiError::Stream {
        kind: Some("overloaded_error".into()),
        message: "Overloaded".into(),
    };
    assert_eq!(
        events,
        [ChatEvent::TextDelta("Hal".into()), ChatEvent::Error(error)]
    );
}

#[test]
fn openai_answer() {
    let server = Server::sse(include_str!("fixtures/openai_ollama.sse"));
    let reply = ask(&server, "o").wait().unwrap();
    assert!(reply.text.contains(','), "{}", reply.text);
    assert_eq!(reply.completion.stop, StopReason::EndTurn);
    assert_eq!(
        reply.completion.model.as_deref(),
        Some("qwen2.5:7b-instruct")
    );
    assert!(reply.usage.unwrap().output_tokens > 0);
    let received = server.received();
    assert_eq!(received.line, "POST /v1/chat/completions HTTP/1.1");
    let bearer = format!("Bearer {KEY}");
    assert_eq!(received.header("authorization"), Some(bearer.as_str()));
    assert_eq!(received.body["messages"][0]["role"], "system");
    assert_eq!(received.body["messages"][1]["content"], "hi");
    assert_eq!(received.body["stream_options"]["include_usage"], true);
}

#[test]
fn openai_reasoning_without_done() {
    let server = Server::sse(concat!(
        ": OPENROUTER PROCESSING\n\n",
        "data: {\"model\":\"m\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null,\"reasoning\":\"Hm.\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":2,\"cost\":0.5}}\n\n",
    ));
    let reply = ask(&server, "o").wait().unwrap();
    assert_eq!(
        (reply.thinking.as_str(), reply.text.as_str()),
        ("Hm.", "Hi")
    );
    assert_eq!(reply.completion.stop, StopReason::MaxTokens);
    assert_eq!(reply.usage.unwrap().cost_usd, Some(0.5));
}

#[test]
fn openai_server_that_does_not_stream() {
    let server = Server::reply(
        "200 OK",
        "content-type: application/json\r\n",
        r#"{"model":"m","choices":[{"message":{"content":"Hi"},"finish_reason":"stop"}]}"#,
    );
    assert_eq!(ask(&server, "o").wait().unwrap().text, "Hi");
}

#[test]
fn a_stream_that_breaks_off_is_an_error() {
    for provider in ["a", "o"] {
        let server = Server::sse(
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"x\"},\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n",
        );
        let error = ask(&server, provider).wait().unwrap_err();
        assert!(matches!(error, AiError::Protocol(_)), "{error:?}");

        // The connection is cut in the middle of the chunked body.
        let server = Server::start(|stream| {
            start_stream(stream);
            send_chunk(stream, b"data: {");
        });
        let error = ask(&server, provider).wait().unwrap_err();
        assert!(matches!(error, AiError::Network(_)), "{error:?}");
    }
}

#[test]
fn status_errors() {
    let error = |status, headers, body: &str, provider| {
        let server = Server::reply(status, headers, body);
        ask(&server, provider).wait().unwrap_err()
    };
    let unauthorized = error(
        "401 Unauthorized",
        "",
        &format!(
            r#"{{"error":{{"message":"Incorrect API key provided: {KEY}.","code":"invalid_api_key"}}}}"#
        ),
        "o",
    );
    assert!(!format!("{unauthorized} {unauthorized:?}").contains(KEY));
    assert_eq!(
        unauthorized,
        AiError::Http {
            status: 401,
            kind: Some("invalid_api_key".into()),
            message: "Incorrect API key provided: [API key].".into()
        }
    );
    assert_eq!(
        error(
            "429 Too Many Requests",
            "retry-after: 7\r\n",
            r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
            "a"
        ),
        AiError::RateLimited {
            retry_after: Some(Duration::from_secs(7)),
            message: "slow down".into()
        }
    );
    let quota = r#"{"error":{"message":"no credit","type":"insufficient_quota","code":"insufficient_quota"}}"#;
    let quota = error("429 Too Many Requests", "", quota, "o");
    assert!(matches!(quota, AiError::Http { status: 429, .. }));
    assert_eq!(
        error("502 Bad Gateway", "", "<html>nginx</html>", "a"),
        AiError::Http {
            status: 502,
            kind: None,
            message: "Bad Gateway".into()
        }
    );
    let redirect = error(
        "307 Temporary Redirect",
        "location: http://evil.example/\r\n",
        "",
        "a",
    );
    assert!(redirect.to_string().contains("evil.example"));
}

#[test]
fn cancelling_a_silent_stream() {
    for provider in ["a", "o"] {
        // Only returns when the client closes the connection.
        let (closed, wait) = flume::bounded(1);
        let server = Server::start(move |stream| {
            start_stream(stream);
            send_chunk(
                stream,
                b"data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"x\"},\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n",
            );
            let _ = stream.read(&mut [0; 1]);
            closed.send(()).unwrap();
        });
        let chat = ask(&server, provider);
        let first = chat.events().recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(first, ChatEvent::TextDelta("x".into()));
        let start = Instant::now();
        chat.canceller().cancel();
        assert_eq!(chat.wait().unwrap_err(), AiError::Cancelled);
        assert!(start.elapsed() < Duration::from_millis(100));
        wait.recv_timeout(Duration::from_secs(2))
            .expect("the connection stays open");
    }
}

#[test]
fn cancelling_before_the_answer_begins() {
    let (closed, wait) = flume::bounded(1);
    let server = Server::start(move |stream| {
        let _ = stream.read(&mut [0; 1]);
        closed.send(()).unwrap();
    });
    let chat = ask(&server, "a");
    server
        .received
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    drop(chat);
    wait.recv_timeout(Duration::from_secs(2))
        .expect("the connection stays open");
}

#[test]
fn cancelling_while_a_model_is_looked_up() {
    let (closed, wait) = flume::bounded(1);
    let server = Server::start(move |stream| {
        let _ = stream.read(&mut [0; 1]);
        closed.send(()).unwrap();
    });
    let (_dir, registry) = registry(&server.url, |_| {});
    let chat = registry.chat(Some("o"), ChatRequest::ask("hi")).unwrap();
    let request = server
        .received
        .recv_timeout(Duration::from_secs(10))
        .unwrap();
    assert_eq!(request.line, "GET /v1/models HTTP/1.1");
    assert!(!chat.wait_stopped(Duration::ZERO));
    chat.cancel();
    wait.recv_timeout(Duration::from_secs(2))
        .expect("the connection stays open");
    assert!(chat.wait_stopped(Duration::from_secs(2)));
    assert_eq!(chat.wait().unwrap_err(), AiError::Cancelled);
}

const ANSWER: &str = r#"{"model":"m","choices":[{"message":{"content":"Hi","reasoning":"Hm."},"finish_reason":"stop"}]}"#;

#[test]
fn ollama_picks_a_model_that_can_chat() {
    let server = Server::json(4, |request| {
        let body = match (request.line.as_str(), request.body["model"].as_str()) {
            ("GET /v1/models HTTP/1.1", _) => {
                r#"{"data":[{"id":"all-minilm"},{"id":"laya"},{"id":"qwen"}]}"#
            }
            ("POST /api/show HTTP/1.1", Some("laya")) => r#"{"capabilities":["decision"]}"#,
            ("POST /api/show HTTP/1.1", Some("qwen")) => {
                r#"{"capabilities":["completion","tools"]}"#
            }
            ("POST /v1/chat/completions HTTP/1.1", Some("qwen")) => ANSWER,
            other => panic!("{other:?}"),
        };
        ("200 OK", body)
    });
    let (_dir, registry) = registry(&server.url, |_| {});
    let chat = registry.chat(Some("o"), ChatRequest::ask("hi")).unwrap();
    assert_eq!(chat.wait().unwrap().text, "Hi");
    server.thread.join().unwrap();
}

#[test]
fn other_servers_use_their_first_model() {
    let server = Server::json(3, |request| match request.line.as_str() {
        "GET /v1/models HTTP/1.1" => ("200 OK", r#"{"data":[{"id":"nomic-embed"},{"id":"a"}]}"#),
        "POST /v1/chat/completions HTTP/1.1" => ("200 OK", ANSWER),
        _ => ("404 Not Found", r#"{"error":"unknown path"}"#),
    });
    let (_dir, registry) = registry(&server.url, |_| {});
    let chat = registry.chat(Some("o"), ChatRequest::ask("hi")).unwrap();
    assert_eq!(chat.wait().unwrap().text, "Hi");
    let last = server.received.iter().last().unwrap();
    assert_eq!(last.body["model"], "a");
}

#[test]
fn a_server_without_a_chat_model_lists_what_it_has() {
    let server = Server::json(1, |_| ("200 OK", r#"{"data":[{"id":"nomic-embed"}]}"#));
    let (_dir, registry) = registry(&server.url, |_| {});
    let chat = registry.chat(Some("o"), ChatRequest::ask("hi")).unwrap();
    let error = chat.wait().unwrap_err();
    assert!(matches!(error, AiError::InvalidConfig { .. }));
    assert!(error.to_string().contains("nomic-embed"), "{error}");
}

/// Ask a provider that was written by hand, while every key is in the environment, and return the
/// credentials the server got.
fn credentials(config: &str, stored: bool) -> (Option<String>, Option<String>) {
    let server = Server::reply("400 Bad Request", "", "{}");
    let config = config.replace("URL", &server.url);
    let config: ProviderConfig = deck_core::toml::from_str(&config).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::with_root(dir.path());
    let secrets = Secrets::with_env(&paths, |name| Some(format!("env-{name}")));
    if stored {
        secrets.set("work", "stored-key").unwrap();
    }
    let settings = AiSettings {
        providers: vec![config],
        ..AiSettings::default()
    };
    let registry = Registry::with_parts(&paths, settings, secrets, Detector::with_dirs([]));
    let request = ChatRequest::ask("hi").with_model("m");
    let _ = registry.chat(Some("work"), request).unwrap().wait();
    let received = server.received();
    let header = |name| received.header(name).map(str::to_owned);
    (header("authorization"), header("x-api-key"))
}

#[test]
fn vendor_keys_do_not_go_to_other_servers() {
    let some = |text: &str| Some(text.to_owned());
    let open_ai = "id = 'work'\nkind = 'open_ai'\nbase_url = 'URL/v1'\n";
    assert_eq!(
        credentials(open_ai, true),
        (some("Bearer stored-key"), None)
    );
    let keyless = format!("{open_ai}requires_key = false");
    assert_eq!(credentials(&keyless, false), (None, None));
    let named = format!("{open_ai}api_key_env = 'WORK_KEY'");
    assert_eq!(
        credentials(&named, true),
        (some("Bearer env-WORK_KEY"), None)
    );

    let anthropic = "id = 'work'\nkind = 'anthropic'\nbase_url = 'URL'\n";
    assert_eq!(credentials(anthropic, true), (None, some("stored-key")));
    let named = format!("{anthropic}api_key_env = 'WORK_KEY'");
    assert_eq!(credentials(&named, true), (None, some("env-WORK_KEY")));
    // Unless the settings ask for it.
    let token = format!("{anthropic}api_key_env = 'ANTHROPIC_AUTH_TOKEN'");
    assert_eq!(
        credentials(&token, true),
        (some("Bearer env-ANTHROPIC_AUTH_TOKEN"), None)
    );
}

#[test]
fn an_oauth_token_does_not_replace_a_missing_key_elsewhere() {
    let server = Server::reply("400 Bad Request", "", "{}");
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::with_root(dir.path());
    let secrets = Secrets::with_env(&paths, |name| {
        (name == "ANTHROPIC_AUTH_TOKEN").then(|| "sk-ant-oat".into())
    });
    secrets.set("kimi", "kimi-key").unwrap();
    let config = BackendConfig::Anthropic(AnthropicConfig {
        base_url: server.url.clone(),
        api_key_env: "KIMI_KEY".into(),
        ..AnthropicConfig::default()
    });
    let settings = AiSettings {
        providers: vec![ProviderConfig::new("kimi", "", config)],
        ..AiSettings::default()
    };
    let registry = Registry::with_parts(&paths, settings, secrets, Detector::with_dirs([]));
    let _ = registry.chat(None, ChatRequest::ask("hi")).unwrap().wait();
    let received = server.received();
    assert_eq!(received.header("x-api-key"), Some("kimi-key"));
    assert_eq!(received.header("authorization"), None);
}

#[test]
fn thinking_can_be_hidden() {
    for (provider, transcript, text) in [
        (
            "a",
            include_str!("fixtures/anthropic_thinking_fallback.sse"),
            "Hi.",
        ),
        (
            "o",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"Hm.\",\"content\":\"Hi\"},\"finish_reason\":\"stop\"}]}\n\n",
            "Hi",
        ),
    ] {
        for show in [true, false] {
            let server = Server::sse(transcript);
            let (_dir, registry) = registry(&server.url, |own| own.show_thinking = show);
            let request = ChatRequest::ask("hi").with_model("m");
            let reply = registry.chat(Some(provider), request).unwrap();
            let reply = reply.wait().unwrap();
            assert_eq!(
                (reply.text.as_str(), !reply.thinking.is_empty()),
                (text, show)
            );
        }
    }
}

#[test]
fn time_limits() {
    let silent = || {
        Server::start(|stream| {
            let _ = stream.read(&mut [0; 1]);
        })
    };
    let run = |server: &Server, change: fn(&mut AiSettings)| {
        let (_dir, registry) = registry(&server.url, change);
        let request = ChatRequest::ask("hi").with_model("m");
        registry
            .chat(Some("a"), request)
            .unwrap()
            .wait()
            .unwrap_err()
    };
    let idle = run(&silent(), |settings| settings.idle_timeout_secs = 1);
    assert_eq!(idle, AiError::Timeout(TimeoutKind::Idle));
    let total = run(&silent(), |settings| settings.total_timeout_secs = 1);
    assert_eq!(total, AiError::Timeout(TimeoutKind::Total));
    // Pings keep an answer alive, but not beyond the total.
    let chatty = Server::start(|stream| {
        start_stream(stream);
        while write!(stream, "8\r\n: ping\n\n\r\n").is_ok() {
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    let total = run(&chatty, |settings| {
        settings.idle_timeout_secs = 1;
        settings.total_timeout_secs = 2;
    });
    assert_eq!(total, AiError::Timeout(TimeoutKind::Total));
}

#[test]
fn a_server_that_is_down() {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let (_dir, registry) = registry(&format!("http://127.0.0.1:{port}"), |_| {});
    let request = ChatRequest::ask("hi").with_model("m");
    let error = registry
        .chat(Some("o"), request)
        .unwrap()
        .wait()
        .unwrap_err();
    assert!(error.to_string().contains("refused"), "{error}");
}

#[test]
fn model_lists() {
    let json = "content-type: application/json\r\n";
    let models = |body: &str, provider: &str| {
        let server = Server::reply("200 OK", json, body);
        let (_dir, registry) = registry(&server.url, |_| {});
        let models = registry.get(provider).unwrap().models().unwrap();
        let models: Vec<_> = models.into_iter().map(|m| (m.id, m.name)).collect();
        (models, server.received().line)
    };
    let (list, line) = models(
        r#"{"data":[{"type":"model","id":"claude-x","display_name":"Claude X"}],"has_more":false}"#,
        "a",
    );
    assert_eq!(list, [("claude-x".to_owned(), "Claude X".to_owned())]);
    assert_eq!(line, "GET /v1/models?limit=1000 HTTP/1.1");
    let (list, line) = models(r#"{"object":"list","data":[{"id":"m"}]}"#, "o");
    assert_eq!(list, [("m".to_owned(), "m".to_owned())]);
    assert_eq!(line, "GET /v1/models HTTP/1.1");
    assert!(models(r#"{"object":"list","data":null}"#, "o").0.is_empty());
}

/// The address is not on this computer, so nothing is sent: the test fails if it tries to.
#[test]
fn a_key_is_not_sent_in_clear() {
    let set = |url: &str, allowed: bool, key: bool| {
        let (dir, registry) = registry("http://192.0.2.1:9", |settings| {
            for provider in &mut settings.providers {
                match &mut provider.backend {
                    BackendConfig::Anthropic(own) => {
                        own.base_url = url.into();
                        own.api_key_env = String::new();
                        own.allow_unencrypted_key = allowed;
                    }
                    BackendConfig::OpenAi(own) => {
                        own.base_url = url.into();
                        own.api_key_env = String::new();
                        own.allow_unencrypted_key = allowed;
                    }
                    _ => {}
                }
            }
        });
        if key {
            registry.secrets().set("a", "k").unwrap();
            registry.secrets().set("o", "k").unwrap();
        }
        (dir, registry)
    };
    for id in ["a", "o"] {
        let readiness = |url: &str, allowed: bool| {
            let (_dir, registry) = set(url, allowed, true);
            registry.get(id).unwrap().readiness()
        };
        for url in [
            "http://192.0.2.1:9",
            "http://box.local/v1",
            "http://192.168.1.5:80",
        ] {
            let refused = AiError::UnencryptedKey {
                provider: id.to_uppercase(),
            };
            assert_eq!(readiness(url, false), Readiness::NotReady(refused.clone()));
            let (_dir, registry) = set(url, false, true);
            let asked = registry.chat(Some(id), ChatRequest::ask("hi").with_model("m"));
            let error = asked.and_then(|chat| chat.wait().map(drop)).unwrap_err();
            assert_eq!(error, refused);
            assert_eq!(readiness(url, true), Readiness::Key(KeySource::File));
        }
        for url in [
            "https://example.com",
            "http://127.0.0.1:9",
            "http://localhost:9",
        ] {
            assert_eq!(readiness(url, false), Readiness::Key(KeySource::File));
        }
    }
    // Without a key, there is nothing to protect.
    let (_dir, registry) = set("http://192.0.2.1:9", false, false);
    let open = registry.get("o").unwrap().readiness();
    assert!(matches!(open, Readiness::Server(_)), "{open:?}");
}
