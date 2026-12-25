//! Times the compositor at 1080p: `cargo run --release -p deck-recorder --example compositor_bench`.

use bytes::Bytes;
use deck_core::media::{PixelFormat, VideoFrame};
use deck_recorder::{CanvasSize, Compositor, FitMode, Rotation, Scene, SceneItem, SourceSpec};
use std::time::{Duration, Instant};

fn noise(width: u32, height: u32, format: PixelFormat) -> VideoFrame {
    let mut seed = 1u32;
    let data: Vec<u8> = (0..width as usize * height as usize)
        .flat_map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = seed.to_le_bytes();
            [a, b, c, 255]
        })
        .collect();
    VideoFrame::packed(width, height, PixelFormat::Bgra8, data, Duration::ZERO)
        .and_then(|frame| frame.convert_to(format))
        .expect("a valid test picture")
}

/// The same picture at another address, like the next frame of a live source.
fn fresh(frame: &VideoFrame) -> VideoFrame {
    let data = Bytes::copy_from_slice(frame.data());
    VideoFrame::packed(
        frame.width(),
        frame.height(),
        frame.format(),
        data,
        frame.pts(),
    )
    .expect("the same size")
}

fn item(id: &str, x: f32, y: f32, width: f32, height: f32) -> SceneItem {
    let source = SourceSpec::Camera { id: id.into() };
    let mut item = SceneItem::new(source, x, y, width, height);
    item.fit = FitMode::Cover;
    item
}

fn time(name: &str, items: Vec<SceneItem>, still: bool, frame: impl Fn(&str) -> VideoFrame) {
    const ROUNDS: usize = 200;
    let mut scene = Scene::new(name);
    scene.items = items;
    let mut compositor = Compositor::new();
    let mut spent = Vec::new();
    for _ in 0..ROUNDS {
        let frames: Vec<(SourceSpec, VideoFrame)> = scene
            .items
            .iter()
            .map(|item| {
                let SourceSpec::Camera { id } = &item.source else {
                    unreachable!("only cameras are used here")
                };
                let frame = frame(id.as_str());
                (
                    item.source.clone(),
                    if still { frame } else { fresh(&frame) },
                )
            })
            .collect();
        let start = Instant::now();
        let out = compositor.render(&scene, CanvasSize::FULL_HD, Duration::ZERO, |spec| {
            frames
                .iter()
                .find(|(s, _)| s == spec)
                .map(|(_, f)| f.clone())
        });
        spent.push(start.elapsed());
        drop(out);
    }
    spent.sort();
    println!(
        "{name:44} median {:5.2} ms, 99% {:5.2} ms",
        spent[ROUNDS / 2].as_secs_f64() * 1e3,
        spent[ROUNDS * 99 / 100].as_secs_f64() * 1e3,
    );
}

fn main() {
    let hd = noise(1920, 1080, PixelFormat::Bgra8);
    let hd_nv12 = noise(1920, 1080, PixelFormat::Nv12);
    let uhd = noise(3840, 2160, PixelFormat::Bgra8);
    let camera = noise(1280, 720, PixelFormat::Nv12);
    let pick = |id: &str| match id {
        "hd" => hd.clone(),
        "hd nv12" => hd_nv12.clone(),
        "uhd" => uhd.clone(),
        _ => camera.clone(),
    };
    let full = |id| item(id, 0.0, 0.0, 1920.0, 1080.0);
    let mut corner = item("camera", 1400.0, 700.0, 480.0, 270.0);
    corner.corner_radius = 24.0;
    let mut faded = full("hd");
    faded.opacity = 0.5;
    let mut turned = full("hd");
    turned.rotation = Rotation::Quarter;

    time("1080p display 1:1", vec![full("hd")], false, pick);
    time("1080p NV12 source 1:1", vec![full("hd nv12")], false, pick);
    time(
        "2160p display shrunk to 1080p",
        vec![full("uhd")],
        false,
        pick,
    );
    time(
        "720p camera enlarged to 1080p",
        vec![full("camera")],
        false,
        pick,
    );
    time(
        "1080p display + rounded camera",
        vec![full("hd"), corner.clone()],
        false,
        pick,
    );
    time(
        "2160p display + rounded camera",
        vec![full("uhd"), corner.clone()],
        false,
        pick,
    );
    time(
        "the same without new frames",
        vec![full("uhd"), corner],
        true,
        pick,
    );
    time(
        "1080p + 1080p at half opacity",
        vec![full("camera"), faded],
        false,
        pick,
    );
    time("1080p turned by 90 degrees", vec![turned], false, pick);

    let mut out = Vec::new();
    let mut spent: Vec<Duration> = (0..200)
        .map(|_| {
            let start = Instant::now();
            deck_recorder::convert_to_nv12(&hd, &mut out);
            start.elapsed()
        })
        .collect();
    spent.sort();
    let median = spent[100].as_secs_f64() * 1e3;
    println!(
        "{:44} median {median:5.2} ms",
        "1080p BGRA to NV12 for the encoder"
    );
}
