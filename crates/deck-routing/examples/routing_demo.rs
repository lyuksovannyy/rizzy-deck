//! Creates the deck's virtual devices, routes a test tone through them into the virtual microphone,
//! checks each step with a fresh look at the audio graph, and removes everything again.
//!
//! ```sh
//! cargo run -p deck-routing --example routing_demo            # the whole tour, silent (Linux)
//! cargo run -p deck-routing --example routing_demo -- list    # only show the graph (any system)
//! cargo run -p deck-routing --example routing_demo -- run     # keep the devices until Enter
//! ```
//!
//! It is silent because the tone only ever goes to virtual devices.

use deck_routing::*;
use std::error::Error;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const NAMESPACE: &str = "rizzy-demo";

fn main() -> std::result::Result<(), Box<dyn Error>> {
    let backend = open_backend(NAMESPACE)?;
    println!("{}: {:#?}\n", backend.name(), backend.capabilities());
    print_graph(&backend.snapshot()?);
    let mode = std::env::args().nth(1);
    if mode.as_deref() == Some("list") {
        return Ok(());
    }
    let capabilities = backend.capabilities();
    if !(capabilities.virtual_sinks && capabilities.virtual_sources) {
        return Err("this system cannot create virtual devices; see the notes above".into());
    }

    let config = RoutingConfig {
        device_prefix: "Rizzy Demo".into(),
        rules: vec![RoutingRule::playback(
            "Rizzy Tone",
            DeviceRef::Channel("music".into()),
        )],
        // The default devices stay as they are.
        system_microphone: false,
        ..RoutingConfig::default()
    };
    let options = RouterOptions {
        namespace: NAMESPACE.into(),
        ..RouterOptions::default()
    };
    let router = Router::start(backend.clone(), config, options)?;
    if let Some(error) = router.reconcile().into_iter().next() {
        return Err(error.into());
    }
    if mode.as_deref() == Some("run") {
        let events = router.subscribe();
        std::thread::spawn(move || events.iter().for_each(|e| println!("{e:?}")));
        println!("running; press Enter to stop");
        std::io::stdin().read_line(&mut String::new())?;
        return Ok(());
    }
    let device = |device: &DeviceRef, direction| {
        let node = router.resolve(device, direction);
        node.ok_or_else(|| RoutingError::NotFound(device.to_string()))
    };
    let game = device(&DeviceRef::Channel("game".into()), Direction::Playback)?;
    let music = device(&DeviceRef::Channel("music".into()), Direction::Playback)?;
    let feed = device(&DeviceRef::Microphone, Direction::Playback)?;
    let microphone = device(&DeviceRef::Microphone, Direction::Recording)?;
    println!("created {} devices", router.devices().len());

    // Starts on Game; the rule moves it to Music.
    let tone = std::env::temp_dir().join(format!("rizzy-tone-{}.raw", std::process::id()));
    let samples = (0..48_000 * 10).flat_map(|i| {
        let sample = (i as f32 * 440.0 / 48_000.0 * std::f32::consts::TAU).sin() * 0.25;
        [sample.to_le_bytes(); 2]
    });
    std::fs::write(&tone, samples.flatten().collect::<Vec<_>>())?;
    let mut player = Command::new("pw-cat")
        .args(["--playback", "--raw", "--format", "f32", "--channels", "2"])
        .args(["--rate", "48000", "--target", &game.name])
        .args(["-P", r#"{ "application.name": "Rizzy Tone" }"#])
        .arg(&tone)
        .stdin(Stdio::null())
        .spawn()?;
    let result = (|| {
        let deadline = Instant::now() + Duration::from_secs(5);
        let stream = loop {
            let graph = backend.snapshot()?;
            let mut streams = graph.streams(Direction::Playback);
            let stream = streams.find(|s| s.app.name == "Rizzy Tone");
            match stream.filter(|s| graph.is_linked(s.id, music.id)) {
                Some(stream) => break stream.clone(),
                None if Instant::now() > deadline => {
                    return Err(RoutingError::NotApplied("the rule did not apply".into()));
                }
                None => std::thread::sleep(Duration::from_millis(50)),
            }
        };
        println!("the rule moved {} to {}", stream.label(), music.label());
        backend.link_nodes(music.id, feed.id)?;
        let graph = backend.snapshot()?;
        let path = graph.is_linked(stream.id, music.id)
            && graph.is_linked(music.id, feed.id)
            && graph.is_linked(feed.id, microphone.id);
        println!(
            "{} -> {} -> {} -> {}: {}",
            stream.label(),
            music.label(),
            feed.label(),
            microphone.label(),
            if path { "linked" } else { "BROKEN" }
        );
        print_graph(&graph);
        Ok(())
    })();
    let _ = player.kill();
    let _ = player.wait();
    let _ = std::fs::remove_file(&tone);
    for error in router.shutdown() {
        eprintln!("while cleaning up: {error}");
    }
    result?;
    let graph = backend.snapshot()?;
    let left = graph
        .nodes
        .values()
        .filter(|n| n.name.starts_with("rizzy_demo"));
    println!("devices left after cleaning up: {}", left.count());
    Ok(())
}

fn print_graph(graph: &Graph) {
    for direction in [Direction::Playback, Direction::Recording] {
        println!("{direction:?}");
        let default = graph.default_device(direction).map(|n| n.id);
        for device in graph.devices(direction) {
            let mark = if Some(device.id) == default { '*' } else { ' ' };
            println!(
                " {mark} {:<4} {}{}",
                device.id,
                device.label(),
                volume(device)
            );
        }
        for stream in graph.streams(direction) {
            let devices = graph.devices_of(stream.id);
            let devices = devices.iter().filter_map(|d| graph.node(*d));
            let devices: Vec<_> = devices.map(Node::label).collect();
            println!(
                "     {} [{}]{} <-> {}",
                stream.label(),
                stream.app.binary,
                volume(stream),
                devices.join(" + ")
            );
        }
    }
    for cable in detect_cables(graph) {
        let usable = if cable.is_usable() {
            "usable"
        } else {
            "needs its app"
        };
        println!(
            "installed: {} ({usable})",
            cable.product.map_or("a cable", VirtualProduct::title)
        );
    }
    println!();
}

fn volume(node: &Node) -> String {
    node.volume.map_or(String::new(), |v| {
        let muted = if v.muted { ", muted" } else { "" };
        format!(" ({:.0} %{muted})", v.level * 100.0)
    })
}
