//! Shows what the plugin passes through, for checking it against a real call:
//! `cargo run -p deck-sunbird --example listen [seconds] [--media]`.
//!
//! Prints every event. With `--media` it also receives every source and prints how much came of
//! it; nothing is kept.

use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

use deck_core::media::{AudioRx, SourceId, VideoRx};
use deck_sunbird::{DiscordSource, Event, Receiver, ReceiverConfig};

#[derive(Default)]
struct Open {
    video: Option<VideoRx>,
    audio: Option<AudioRx>,
    frames: usize,
    size: (u32, u32),
    samples: usize,
    loudest: f32,
}

impl Open {
    fn new(discord: &Receiver, source: &DiscordSource) -> Self {
        let (id, kind) = (&source.info.id, source.kind);
        Self {
            video: discord.open_video(id).ok().filter(|_| kind.has_video()),
            audio: discord.open_audio(id).ok().filter(|_| kind.has_audio()),
            ..Self::default()
        }
    }

    fn take(&mut self) {
        for frame in self.video.iter().flat_map(|rx| rx.try_iter()) {
            self.frames += 1;
            self.size = (frame.width(), frame.height());
        }
        for chunk in self.audio.iter().flat_map(|rx| rx.try_iter()) {
            self.samples += chunk.frames();
            let samples = chunk.samples().iter();
            self.loudest = samples.fold(self.loudest, |max, s| max.max(s.abs()));
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).collect::<Vec<_>>();
    let media = args.iter().any(|a| a == "--media");
    args.retain(|a| a != "--media");
    let seconds = args.first().map_or(Ok(30), |a| a.parse())?;

    let discord = Receiver::start(ReceiverConfig::new("listen example")?)?;
    let events = discord.events();
    let mut open: BTreeMap<SourceId, Open> = BTreeMap::new();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(seconds) {
        if let Ok(event) = events.recv_timeout(Duration::from_millis(20)) {
            println!("{:7.3} {event:?}", start.elapsed().as_secs_f32());
            if let Event::SourceAdded(source) = &event
                && media
            {
                let id = source.info.id.clone();
                open.entry(id)
                    .or_insert_with(|| Open::new(&discord, source));
            }
        }
        open.values_mut().for_each(Open::take);
    }
    for (id, open) in &open {
        println!(
            "{id}: {} pictures of {:?}, {} samples with a peak of {:.3}",
            open.frames, open.size, open.samples, open.loudest
        );
    }
    println!("{:?}\n{:?}", discord.status(), discord.stats());
    discord.shutdown();
    Ok(())
}
