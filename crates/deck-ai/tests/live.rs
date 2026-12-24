//! Real answers from real backends. They need programs, keys or servers, and may cost a little:
//!
//! ```sh
//! cargo test -p deck-ai --test live -- --ignored --nocapture claude
//! ```
//!
//! `DECK_AI_MODEL_<ID>`, such as `DECK_AI_MODEL_OLLAMA`, picks the model of a provider.

use deck_ai::{AiError, AiSettings, ChatEvent, ChatRequest, HarnessKind, Readiness, Registry};
use deck_core::paths::Paths;
use std::time::{Duration, Instant};

fn registry() -> (tempfile::TempDir, Registry) {
    let dir = tempfile::tempdir().unwrap();
    let registry = Registry::new(&Paths::with_root(dir.path()), AiSettings::default());
    (dir, registry)
}

fn model(id: &str) -> Option<String> {
    let name = format!("DECK_AI_MODEL_{}", id.to_uppercase().replace('-', "_"));
    std::env::var(name).ok()
}

fn answers(id: &str) {
    let (_dir, registry) = registry();
    let provider = registry.get(id).unwrap();
    if let Readiness::NotReady(error) = provider.readiness() {
        panic!("{id} cannot be tested here: {error}");
    }
    let mut request =
        ChatRequest::ask("What is 17 * 23? Reply with the number only, and use no tools.");
    request.model = model(id);
    let start = Instant::now();
    let chat = registry.chat(Some(id), request).unwrap();
    let mut text = String::new();
    let mut deltas = 0;
    loop {
        match chat
            .events()
            .recv_timeout(Duration::from_secs(300))
            .unwrap()
        {
            ChatEvent::TextDelta(delta) => {
                deltas += 1;
                text += &delta;
            }
            ChatEvent::Done(done) => {
                println!(
                    "{id}: {text:?} in {deltas} deltas, {:?}, {done:?}",
                    start.elapsed()
                );
                break;
            }
            ChatEvent::Error(error) => panic!("{id}: {error}"),
            other => println!("{id}: {other:?}"),
        }
    }
    assert!(text.contains("391"), "{text}");
}

fn cancels(id: &str) {
    let (_dir, registry) = registry();
    let mut request = ChatRequest::ask("Write a very long story about a marmot.");
    request.model = model(id);
    let chat = registry.chat(Some(id), request).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    let start = Instant::now();
    chat.cancel();
    assert_eq!(chat.wait().unwrap_err(), AiError::Cancelled);
    assert!(start.elapsed() < Duration::from_millis(200));
}

macro_rules! live {
    ($($name:ident: $id:literal,)*) => {$(
        #[test]
        #[ignore = "needs the real backend"]
        fn $name() {
            answers($id);
            cancels($id);
        }
    )*};
}

live! {
    anthropic: "anthropic",
    openai: "openai",
    openrouter: "openrouter",
    ollama_api: "ollama-api",
    lm_studio: "lm-studio",
    llama_cpp: "llama-cpp",
    vllm: "vllm",
    claude: "claude",
    codex: "codex",
    omp: "omp",
    opencode: "opencode",
    gemini: "gemini",
    pi: "pi",
    ollama: "ollama",
}

#[test]
#[ignore = "runs the installed programs"]
fn detection() {
    let (_dir, registry) = registry();
    let start = Instant::now();
    for (kind, install) in registry.detector().detect_all() {
        println!(
            "{}: {} {:?}",
            kind.id(),
            install.path.display(),
            install.version
        );
        assert!(install.version.is_some());
    }
    println!("first pass: {:?}", start.elapsed());
    let start = Instant::now();
    registry.detector().detect_all();
    println!("cached: {:?}", start.elapsed());
}

#[test]
#[ignore = "runs the installed programs and asks a local Ollama"]
fn model_lists() {
    let (_dir, registry) = registry();
    let installed = |kind: HarnessKind| registry.detector().find(kind.program()).is_some();
    for kind in HarnessKind::ALL.into_iter().filter(|kind| installed(*kind)) {
        let models = registry.get(kind.id()).unwrap().models().unwrap();
        println!(
            "{}: {} models, first {:?}",
            kind.id(),
            models.len(),
            models.first()
        );
    }
    println!("{:?}", registry.get("ollama-api").unwrap().models());
}
