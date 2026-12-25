//! Against the real audio system. Silent, but needs a default output device:
//! `cargo test -p deck-audio --test devices -- --ignored`.

use deck_audio::{
    AudioEngine, CpalBackend, DeviceSelection, Direction, Endpoint, EngineConfig, MixId,
    MixerHandle, StreamState,
};
use std::time::{Duration, Instant};

const MONITOR: Endpoint = Endpoint::Mix(MixId::Monitor);

fn wait_for(mixer: &MixerHandle, wanted: impl Fn(&StreamState) -> bool) {
    let start = Instant::now();
    while !wanted(&mixer.stream_status(MONITOR).state) {
        let state = mixer.stream_status(MONITOR).state;
        assert!(start.elapsed() < Duration::from_secs(10), "{state:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(target_os = "linux")]
fn threads() -> usize {
    std::fs::read_dir("/proc/self/task").unwrap().count()
}

#[cfg(not(target_os = "linux"))]
fn threads() -> usize {
    0
}

#[test]
#[ignore = "needs an audio device"]
fn streams_open_and_close_without_leaving_threads_behind() {
    let engine = AudioEngine::start(EngineConfig::default()).unwrap();
    let mixer = engine.handle();
    let mut counts = Vec::new();
    for _ in 0..8 {
        mixer
            .select_output(MixId::Monitor, DeviceSelection::Default)
            .unwrap();
        wait_for(&mixer, |state| matches!(state, StreamState::Running { .. }));
        std::thread::sleep(Duration::from_millis(100));
        mixer
            .select_output(MixId::Monitor, DeviceSelection::None)
            .unwrap();
        wait_for(&mixer, |state| *state == StreamState::Idle);
        std::thread::sleep(Duration::from_millis(100));
        counts.push(threads());
    }
    println!("threads after each round: {counts:?}");
    assert!(counts[7] <= counts[0] + 1, "{counts:?}");
}

#[test]
#[ignore = "needs an audio device"]
fn the_default_output_tells_its_formats() {
    let engine = AudioEngine::start(EngineConfig::default()).unwrap();
    std::thread::sleep(Duration::from_secs(1));
    let devices = engine.handle().devices();
    let device = devices.default_device(Direction::Output).unwrap();
    assert!(device.format.is_some());
    let formats = CpalBackend::supported_formats(&device.id, Direction::Output).unwrap();
    assert!(!formats.is_empty());
    println!(
        "{}: {} formats, first {:?}",
        device.id,
        formats.len(),
        formats[0]
    );
}
