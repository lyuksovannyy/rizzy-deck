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

/// The process groups started by this process: one for each running harness.
#[cfg(unix)]
fn groups() -> Vec<u32> {
    let output = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,ppid=,pgid="])
        .output()
        .unwrap();
    let own = std::process::id();
    let output = String::from_utf8(output.stdout).unwrap();
    let row = |line: &str| -> Vec<u32> {
        let words = line.split_whitespace();
        words.map(|word| word.parse().unwrap()).collect()
    };
    let rows = output.lines().map(row);
    rows.filter(|row| row[1] == own && row[0] == row[2])
        .map(|row| row[0])
        .collect()
}

/// Whether anything is left of a process group.
#[cfg(unix)]
fn group_exists(group: u32) -> bool {
    let output = std::process::Command::new("ps")
        .args(["-A", "-o", "pgid=,stat="])
        .output()
        .unwrap();
    let output = String::from_utf8(output.stdout).unwrap();
    output.lines().any(|line| {
        let mut words = line.split_whitespace();
        // A zombie whose parent did not collect it yet is as good as gone.
        words.next() == Some(&group.to_string()) && !words.next().unwrap().starts_with('Z')
    })
}

/// Cancelling ends the event stream at once whether or not the backend stops, so look at that too.
fn cancels(id: &str) {
    let (_dir, registry) = registry();
    let mut request = ChatRequest::ask("Write a very long story about a marmot.");
    request.model = model(id);
    let chat = registry.chat(Some(id), request).unwrap();
    std::thread::sleep(Duration::from_secs(2));
    assert!(
        !chat.wait_stopped(Duration::ZERO),
        "{id} ended too early to be cancelled"
    );
    #[cfg(unix)]
    let groups = groups();
    #[cfg(unix)]
    if HarnessKind::ALL.iter().any(|kind| kind.id() == id) {
        assert_eq!(groups.len(), 1, "{id}");
    }
    let canceller = chat.canceller();
    let start = Instant::now();
    chat.cancel();
    assert_eq!(chat.wait().unwrap_err(), AiError::Cancelled);
    assert!(start.elapsed() < Duration::from_millis(200));
    assert!(
        canceller.wait_stopped(Duration::from_secs(3)),
        "the worker of {id} still runs"
    );
    println!("{id}: stopped after {:?}", start.elapsed());
    #[cfg(unix)]
    for group in groups {
        while group_exists(group) {
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{id}: group {group} still runs"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// One test at a time: `cancels` looks at the child processes.
static ALONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

macro_rules! live {
    ($($name:ident: $id:literal,)*) => {$(
        #[test]
        #[ignore = "needs the real backend"]
        fn $name() {
            let _alone = ALONE.lock().unwrap_or_else(|error| error.into_inner());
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
    let _alone = ALONE.lock().unwrap_or_else(|error| error.into_inner());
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
    let _alone = ALONE.lock().unwrap_or_else(|error| error.into_inner());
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
