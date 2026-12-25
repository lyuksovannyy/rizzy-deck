//! Plays a sound file on the default output device through the soundboard's player.
//!
//! ```sh
//! cargo run -p deck-soundboard --example play -- airhorn.mp3 [options]
//!   --volume 0.5     linear gain
//!   --start 1.5      trim start, in seconds
//!   --end 3          trim end, in seconds
//!   --fade 0.2       fade in and out, in seconds
//!   --loop 5         loop, and stop after 5 seconds
//!   --stream         read the file while playing even if it is short
//!   --both           also run a microphone renderer, without a device
//! ```

use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{FromSample, SampleFormat, SizedSample};
use deck_soundboard::{
    EndReason, PlayRequest, Player, PlayerConfig, PlayerEvent, Renderer, SoundId, Target, probe,
};
use std::error::Error;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let file = args.next().ok_or("usage: play <file> [options]")?;
    let mut request = PlayRequest::new(SoundId::new("example"), &file);
    let mut stop_after = None;
    let (mut stream_it, mut both) = (false, false);
    while let Some(option) = args.next() {
        let mut number = || -> Result<f64, Box<dyn Error>> {
            let value = args.next().ok_or(format!("{option} needs a number"))?;
            Ok(value.parse()?)
        };
        match option.as_str() {
            "--volume" => request.volume = number()? as f32,
            "--start" => request.trim_start = Duration::try_from_secs_f64(number()?)?,
            "--end" => request.trim_end = Some(Duration::try_from_secs_f64(number()?)?),
            "--fade" => {
                request.fade_in = Duration::try_from_secs_f64(number()?)?;
                request.fade_out = request.fade_in;
            }
            "--loop" => {
                request.looped = true;
                stop_after = Some(Duration::try_from_secs_f64(number()?)?);
            }
            "--stream" => stream_it = true,
            "--both" => both = true,
            other => return Err(format!("unknown option {other}").into()),
        }
    }
    let info = probe(&file)?;
    println!(
        "{file}: {}/{}, {} Hz, {} channels, {:?}",
        info.container, info.codec, info.sample_rate, info.channels, info.duration
    );

    let device = cpal::default_host()
        .default_output_device()
        .ok_or("there is no output device")?;
    let config = device.default_output_config()?;
    println!("device: {}, {config:?}", device.id()?);

    let player = Player::new(PlayerConfig {
        sample_rate: config.sample_rate(),
        memory_limit: Duration::from_secs(if stream_it { 0 } else { 30 }),
        ..PlayerConfig::default()
    })?;
    if !stream_it {
        let start = Instant::now();
        let loaded = player.load(&file)?;
        println!("in memory: {loaded}, after {:?}", start.elapsed());
    }
    let frames = Arc::new(AtomicU64::new(0));
    let monitor = player.renderer(Target::Monitor);
    let stream = match config.sample_format() {
        SampleFormat::F32 => open::<f32>(&device, config.into(), monitor, frames.clone())?,
        SampleFormat::I16 => open::<i16>(&device, config.into(), monitor, frames.clone())?,
        SampleFormat::I32 => open::<i32>(&device, config.into(), monitor, frames.clone())?,
        SampleFormat::U8 => open::<u8>(&device, config.into(), monitor, frames.clone())?,
        other => return Err(format!("the example does not write {other} samples").into()),
    };
    stream.play()?;
    if both {
        let mut microphone = player.renderer(Target::Microphone);
        std::thread::spawn(move || {
            let mut out = vec![0.0; 480 * 2];
            loop {
                microphone.render(&mut out, 2, microphone.sample_rate());
                std::thread::sleep(Duration::from_millis(10));
            }
        });
    }

    let events = player.subscribe();
    let started = Instant::now();
    let voice = player.play(&request)?;
    let mut last_print = Duration::ZERO;
    loop {
        if stop_after.is_some_and(|after| started.elapsed() > after) {
            player.stop(voice);
            stop_after = None;
        }
        match events.recv()? {
            PlayerEvent::Progress(info) => {
                if started.elapsed() - last_print > Duration::from_millis(500) {
                    last_print = started.elapsed();
                    println!("{:7.3?} of {:?}", info.position, info.duration);
                }
            }
            PlayerEvent::Finished { reason, .. } => {
                println!(
                    "{reason:?} after {:?}; the device took {} frames",
                    started.elapsed(),
                    frames.load(Ordering::Relaxed)
                );
                return match reason {
                    EndReason::Completed | EndReason::Stopped => Ok(()),
                    other => Err(format!("{other:?}").into()),
                };
            }
            other => println!("{other:?}"),
        }
    }
}

fn open<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    mut renderer: Renderer,
    frames: Arc<AtomicU64>,
) -> Result<cpal::Stream, cpal::Error> {
    let (channels, rate) = (config.channels, config.sample_rate);
    let mut mix = vec![0.0f32; 16_384];
    device.build_output_stream(
        config,
        move |out: &mut [T], _: &cpal::OutputCallbackInfo| {
            let whole = mix.len() / usize::from(channels) * usize::from(channels);
            for part in out.chunks_mut(whole) {
                let mix = &mut mix[..part.len()];
                renderer.render(mix, channels, rate);
                for (out, sample) in part.iter_mut().zip(mix) {
                    *out = T::from_sample(sample.clamp(-1.0, 1.0));
                }
            }
            frames.fetch_add(
                (out.len() / usize::from(channels)) as u64,
                Ordering::Relaxed,
            );
        },
        |error| eprintln!("stream error: {error}"),
        None,
    )
}
