//! Plays the default microphone, or a named source, through the mixer to the default output, or a
//! named sink, and shows what goes on.
//!
//! ```sh
//! cargo run -p deck-audio --example passthrough -- --seconds 5 --gain -20
//! cargo run -p deck-audio --example passthrough -- --list
//! ```
//!
//! With speakers this can feed back; use headphones or a low `--gain`.

use deck_audio::{
    AudioEngine, AudioError, ChannelConfig, DeviceId, DeviceSelection, Endpoint, EngineConfig,
    Meter, MixId, SourceConfig, TapPoint,
};
use std::time::{Duration, Instant};

struct Options {
    seconds: f64,
    gain: f32,
    input: DeviceSelection,
    output: DeviceSelection,
    tone: Option<f64>,
    list: bool,
}

fn options() -> Result<Options, String> {
    let mut options = Options {
        seconds: 5.0,
        gain: 0.0,
        input: DeviceSelection::Default,
        output: DeviceSelection::Default,
        tone: None,
        list: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--list" {
            options.list = true;
            continue;
        }
        let value = args.next().ok_or(format!("{arg} needs a value"))?;
        let number = || value.parse::<f64>().map_err(|e| format!("{arg}: {e}"));
        match arg.as_str() {
            "--seconds" => options.seconds = number()?,
            "--gain" => options.gain = number()? as f32,
            "--tone" => options.tone = Some(number()?),
            "--input" => options.input = DeviceSelection::Id(DeviceId::new(value)),
            "--output" => options.output = DeviceSelection::Id(DeviceId::new(value)),
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    Ok(options)
}

fn bar(meter: Meter) -> String {
    let [left, right] = meter.peak_db();
    let peak = left.max(right);
    let filled = ((peak + 60.0) / 3.0).clamp(0.0, 20.0) as usize;
    format!("[{:<20}] {peak:6.1} dB", "#".repeat(filled))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = options()?;
    let engine = AudioEngine::start(EngineConfig::default())?;
    let mixer = engine.handle();
    let events = mixer.subscribe();
    if options.list {
        std::thread::sleep(Duration::from_millis(1_500));
        for device in mixer.devices().0 {
            let mark = if device.is_default { '*' } else { ' ' };
            println!(
                "{mark} {:?} {} ({})",
                device.direction, device.id, device.name
            );
            println!("      {:?} loopback: {}", device.format, device.is_loopback);
        }
        return Ok(());
    }

    let source = match options.tone {
        Some(frequency) => SourceConfig::Tone {
            frequency,
            level_db: 0.0,
        },
        None => SourceConfig::Device {
            device: options.input,
        },
    };
    let channel = mixer.add_channel(ChannelConfig::new("Input", source))?;
    mixer.set_hear_in_monitor(channel, true)?;
    mixer.set_fader(channel, MixId::Monitor, options.gain)?;
    mixer.select_output(MixId::Monitor, options.output)?;
    let tap = mixer.tap(TapPoint::ChannelPreFader(channel))?;

    let start = Instant::now();
    let (mut frames, mut gaps, mut end) = (0, 0, None);
    while start.elapsed().as_secs_f64() < options.seconds {
        std::thread::sleep(Duration::from_millis(500));
        for event in events.drain() {
            println!("event: {event:?}");
        }
        for chunk in tap.receiver().drain() {
            frames += chunk.frames();
            gaps += usize::from(end.is_some_and(|end: Duration| {
                end.abs_diff(chunk.pts()) > Duration::from_micros(100)
            }));
            end = Some(chunk.pts() + chunk.duration());
        }
        let meters = mixer.meters();
        let input = mixer.stream_status(Endpoint::Channel(channel));
        let output = mixer.stream_status(Endpoint::Mix(MixId::Monitor));
        println!(
            "{:5.1}s in {} out {} | in {:.1} ms {} ppm {} dry {} lost | out {:.1} ms {} ppm {} dry {} lost | load {:.1}%",
            start.elapsed().as_secs_f64(),
            bar(meters.channels[0].1),
            bar(meters.monitor),
            input.latency.as_secs_f64() * 1e3,
            input.drift_ppm,
            input.underruns,
            input.dropped_frames,
            output.latency.as_secs_f64() * 1e3,
            output.drift_ppm,
            output.underruns,
            output.dropped_frames,
            mixer.load() * 100.0,
        );
    }
    println!(
        "tap: {frames} frames, {gaps} jumps in time, {} lost",
        tap.dropped_frames()
    );
    drop(engine);
    assert!(matches!(
        mixer.set_muted(channel, true),
        Err(AudioError::EngineStopped)
    ));
    Ok(())
}
