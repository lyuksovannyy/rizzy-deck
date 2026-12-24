//! The user's own microphone, which Discord does not dump.
//!
//! Recorded a second time from PulseAudio or PipeWire with their `parec`, or with FFmpeg, and
//! only during a call while the app is connected: to pass it on if the app wants that, and to tell
//! when the user speaks, which Discord does not tell anybody. The latter ends while the user is
//! muted. Tools that turn microphones up and down per
//! program, for push-to-talk for example, go by its name, so it goes by Discord's.

use std::{
    io::Read,
    process::{Child, ChildStdout, Command, Stdio},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use deck_sunbird::{Waker, clock, protocol::StreamKey, ring::Format};

use super::sound::{SampleClock, Speech, peak};
use crate::engine::Core;

const RATE: u32 = 48_000;
/// 20 ms of mono.
const PIECE: usize = RATE as usize / 50 * 2;
/// What the sound server collects before it hands sound out.
const LATENCY: u64 = 20_000_000;
/// After the first failure; doubles up to the longest one.
const RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_secs(60);
const NAME: &str = "Discord Rizzy Deck Passthrough";

struct Shared {
    core: Arc<Core>,
    user: String,
    stream: StreamKey,
    source: String,
    muted: AtomicBool,
    failed: AtomicBool,
    stop: AtomicBool,
    waker: Waker,
    child: Mutex<Option<Child>>,
}

pub struct Mic {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Mic {
    pub fn start(
        core: Arc<Core>,
        user: String,
        id: String,
        source: String,
    ) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            core,
            user,
            stream: StreamKey::audio(id),
            source,
            muted: AtomicBool::new(true),
            failed: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            waker: Waker::new()?,
            child: Mutex::new(None),
        });
        let thread = std::thread::Builder::new()
            .name("rizzy-deck-mic".into())
            .spawn({
                let shared = shared.clone();
                move || shared.run()
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Whether it was started for this user and source.
    pub fn is_for(&self, id: &str, source: &str) -> bool {
        self.shared.stream.source == id && self.shared.source == source
    }

    /// The sound it passes on.
    pub fn stream(&self) -> &StreamKey {
        &self.shared.stream
    }

    /// Muted in Discord means silence here.
    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Release);
    }

    pub fn failed(&self) -> bool {
        self.shared.failed.load(Ordering::Acquire)
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.shared.kill();
        self.shared.waker.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.shared
            .core
            .server
            .set_speaking(&self.shared.user, false);
    }
}

/// `parec` first: it starts faster and adds less delay.
fn commands(source: &str) -> [Command; 2] {
    #[cfg(test)]
    if let Some(script) = source.strip_prefix("sh:") {
        // Something that needs no sound server.
        return [(); 2].map(|()| {
            let mut shell = Command::new("sh");
            shell.args(["-c", script]);
            shell
        });
    }
    let mut parec = Command::new("parec");
    parec.args(["--raw", "--format=s16le", "--rate=48000", "--channels=1"]);
    parec.args([
        "--latency-msec=20",
        "--client-name",
        NAME,
        "--stream-name",
        NAME,
    ]);
    parec.arg("--property=application.process.binary=discord-phoenix");
    if !source.is_empty() {
        parec.arg(format!("--device={source}"));
    }
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "pulse",
        "-name",
        NAME,
    ]);
    ffmpeg.args(["-fragment_size", "1920", "-i"]);
    ffmpeg.arg(if source.is_empty() { "default" } else { source });
    ffmpeg.args(["-ac", "1", "-ar", "48000", "-f", "s16le", "pipe:1"]);
    ffmpeg.env(
        "PULSE_PROP",
        format!("application.name='{NAME}' application.process.binary='discord-phoenix'"),
    );
    [parec, ffmpeg]
}

impl Shared {
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    fn kill(&self) {
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(mut child) = child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn spawn(&self) -> Result<ChildStdout, String> {
        let mut problem = "neither parec nor ffmpeg is installed".to_owned();
        for mut command in commands(&self.source) {
            // Sunbird is loaded into Discord by this variable.
            command.env_remove("LD_PRELOAD");
            command.stdin(Stdio::null()).stderr(Stdio::null());
            match command.stdout(Stdio::piped()).spawn() {
                Ok(mut child) => {
                    let output = child.stdout.take().ok_or("no output")?;
                    let mut slot = self.child.lock().unwrap_or_else(PoisonError::into_inner);
                    *slot = Some(child);
                    return Ok(output);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => problem = e.to_string(),
            }
        }
        Err(problem)
    }

    fn run(&self) {
        let mut pause = RETRY;
        while !self.stopping() {
            let result = self.spawn();
            // Stopped just before the program was there to be killed.
            if self.stopping() {
                break;
            }
            let problem = match result {
                Ok(output) => {
                    let heard = self.listen(output);
                    if heard {
                        pause = RETRY;
                        "it ended".to_owned()
                    } else {
                        "there is no such microphone, or no sound server".to_owned()
                    }
                }
                Err(e) => e,
            };
            self.kill();
            if self.stopping() {
                break;
            }
            if !self.failed.swap(true, Ordering::AcqRel) {
                log::warn!("microphone: {problem}");
                self.core.waker.wake();
            }
            self.waker.wait(Some(pause));
            pause = (pause * 2).min(LONGEST_RETRY);
        }
        self.kill();
    }

    /// Passes sound on until it ends. Whether there was any.
    fn listen(&self, mut output: ChildStdout) -> bool {
        let format = Format::PcmI16 {
            rate: RATE,
            channels: 1,
        };
        let mut piece = [0; PIECE];
        let mut times = SampleClock::default();
        let mut speech = Speech::default();
        let mut heard = false;
        while output.read_exact(&mut piece).is_ok() && !self.stopping() {
            heard = true;
            if self.failed.swap(false, Ordering::AcqRel) {
                self.core.waker.wake();
            }
            if self.muted.load(Ordering::Acquire) {
                piece.fill(0);
            }
            let now = clock::now_ns().saturating_sub(LATENCY);
            let ts = times.stamp(now, PIECE / 2, RATE);
            let server = &self.core.server;
            server.publish(&self.stream, format, ts, PIECE, |slot| {
                slot.copy_from_slice(&piece);
                true
            });
            server.set_speaking(&self.user, speech.hear(peak(&piece), Instant::now()));
        }
        heard
    }
}
