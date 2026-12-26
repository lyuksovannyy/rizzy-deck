//! Plays a recording in a window and measures it: pictures per second on the screen, what drawing one costs,
//! and how long it takes to go to another time.
//!
//! ```sh
//! crates/deck-routing/tests/private-pipewire.sh sh -c \
//!     'PULSE_SERVER=unix:$XDG_RUNTIME_DIR/pulse/native ALSA_CONFIG_PATH=/dev/null \
//!     exec crates/deck-input/tests/nested.sh "$@"' - \
//!     target/debug/examples/play_recording <a copy of a recording> [images|textures] [seconds]
//! ```
//!
//! It is meant for a compositor and an audio session of its own, as above. It has no sound unless
//! `PULSE_SERVER` is the server of a private session and ALSA has no devices: the compositor has a runtime
//! folder of its own, in which the server would not be found, and then the sound would go to ALSA. The folder
//! of the recording is only read.
//!
//! `images` makes a `RenderImage` of every picture, as the page does; `textures` writes them into a
//! `DynamicTexture`. `nothing` in their place only measures the player, and `empty` how many frames per second
//! an empty window gets here at best. `flashes` says at which time of the day the first video turns from dark to
//! bright, to compare that with a recording of the private sound output.
//!
//! With three videos (3440x1440 and two of 1920x1080) in a headless KWin, both ways and an empty window alike got
//! about 55 frames per second, so that is the most this compositor gives. An image takes the main thread up to
//! 0.8 ms more per frame than a texture, and the player 1 ms, which is not enough to do without the simpler `RenderImage`.

use deck_core::flume;
use deck_core::media::{PixelFormat, VideoFrame};
use deck_recorder::takes::{
    LayoutMode, Media, PlayView, Player, Seek, Shown, StageRect, StageSize, TakeView, arrange,
};
use deck_recorder::{CanvasSize, Manifest};
use gpui_kit::*;
use rizzy_deck::bridge;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::{PlaybackSystem, SilentOutput};
use std::collections::BTreeMap;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

const SIZE: (f32, f32) = (1600.0, 1000.0);

#[derive(Clone, Copy, PartialEq)]
enum How {
    Images,
    Textures,
    Nothing,
    Empty,
    Flashes,
}

enum Picture {
    Image(Arc<RenderImage>),
    Texture(DynamicTexture, Size<DevicePixels>),
}

/// What came from the player: when, for which time, and which videos.
type Log = Arc<Mutex<Vec<(Instant, Duration, Vec<usize>)>>>;

enum New {
    Image(Arc<RenderImage>),
    Frame(VideoFrame),
}

struct Stage {
    how: How,
    places: Vec<(usize, StageRect)>,
    pictures: BTreeMap<usize, Picture>,
    old: Vec<Arc<RenderImage>>,
    window: AnyWindowHandle,
    /// When a frame with a new picture was drawn, and how long that took.
    drawn: Arc<Mutex<Vec<(Instant, Duration)>>>,
    uploads: Vec<Duration>,
    _pictures: Task<()>,
}

fn to_image(frame: &VideoFrame) -> Option<Arc<RenderImage>> {
    assert_eq!(frame.format(), PixelFormat::Bgra8);
    let mut pixels = Vec::with_capacity(frame.data().len());
    for row in frame.rows(0) {
        pixels.extend_from_slice(row);
    }
    let picture = image::RgbaImage::from_raw(frame.width(), frame.height(), pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

impl Stage {
    fn take(&mut self, new: Vec<Vec<(usize, New)>>, cx: &mut Context<Self>) {
        let start = Instant::now();
        // Only the last one of each video counts.
        let newest: BTreeMap<usize, New> = new.into_iter().flatten().collect();
        for (tile, new) in newest {
            match new {
                New::Image(image) => {
                    if let Some(Picture::Image(old)) =
                        self.pictures.insert(tile, Picture::Image(image))
                    {
                        self.old.push(old);
                    }
                }
                New::Frame(frame) => {
                    let size = size(
                        DevicePixels(frame.width() as i32),
                        DevicePixels(frame.height() as i32),
                    );
                    let stride = frame.stride() as u32;
                    let known = self.pictures.get(&tile);
                    let known = match known {
                        Some(Picture::Texture(texture, now)) if *now == size => Some(*texture),
                        _ => None,
                    };
                    let done = self.window.update(cx, |_, window, _| match known {
                        Some(texture) => window
                            .update_dynamic_texture(
                                texture,
                                Bounds::new(point(DevicePixels(0), DevicePixels(0)), size),
                                frame.data(),
                                stride,
                            )
                            .map(|()| texture),
                        None => window.create_dynamic_texture(size, frame.data(), stride),
                    });
                    match done {
                        Ok(Ok(texture)) => {
                            let texture = Picture::Texture(texture, size);
                            self.pictures.insert(tile, texture);
                        }
                        Ok(Err(error)) => eprintln!("no texture: {error:#}"),
                        Err(error) => eprintln!("no window: {error:#}"),
                    }
                }
            }
        }
        self.uploads.push(start.elapsed());
        cx.notify();
    }
}

impl Render for Stage {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let start = Instant::now();
        for old in self.old.drain(..) {
            let _ = window.drop_image(old);
        }
        let videos = self.places.iter().filter_map(|(tile, rect)| {
            let room = div()
                .absolute()
                .left(px(rect.x))
                .top(px(rect.y))
                .w(px(rect.width))
                .h(px(rect.height));
            Some(match self.pictures.get(tile)? {
                Picture::Image(image) => {
                    room.child(img(image.clone()).size_full().object_fit(ObjectFit::Fill))
                }
                Picture::Texture(texture, _) => {
                    let texture = *texture;
                    let paint = move |bounds, (), window: &mut Window, _: &mut App| {
                        let _ = window.paint_dynamic_texture(bounds, texture);
                    };
                    room.child(canvas(|_, _, _| (), paint).size_full())
                }
            })
        });
        let videos: Vec<_> = videos.collect();
        let drawn = self.drawn.clone();
        let is_empty = videos.is_empty() && self.how != How::Empty;
        if self.how == How::Empty {
            window.request_animation_frame();
        }
        let done = move |_, (), _: &mut Window, _: &mut App| {
            if !is_empty {
                drawn.lock().unwrap().push((start, start.elapsed()));
            }
        };
        div()
            .size_full()
            .bg(black())
            .relative()
            .children(videos)
            .child(canvas(|_, _, _| (), done).absolute())
    }
}

/// How long a thread of this process with this name was on the processor.
fn busy(name: &str) -> Duration {
    let Ok(threads) = std::fs::read_dir("/proc/self/task") else {
        return Duration::ZERO;
    };
    let times = threads.filter_map(|thread| {
        let thread = thread.ok()?.path();
        let is_it = match name {
            "main" => thread.file_name()?.to_str()? == std::process::id().to_string(),
            name => std::fs::read_to_string(thread.join("comm")).ok()?.trim() == name,
        };
        let times = std::fs::read_to_string(thread.join("schedstat")).ok()?;
        let nanos = times.split(' ').next()?.parse().ok()?;
        is_it.then(|| Duration::from_nanos(nanos))
    });
    times.sum()
}

/// What the ffmpegs that this process started are doing.
fn children() -> String {
    let parent = std::process::id().to_string();
    let Ok(all) = std::fs::read_dir("/proc") else {
        return String::new();
    };
    let found = all.filter_map(|process| {
        let process = process.ok()?.path();
        let status = std::fs::read_to_string(process.join("stat")).ok()?;
        let fields: Vec<&str> = status.rsplit_once(") ")?.1.split(' ').collect();
        if *fields.get(1)? != parent {
            return None;
        }
        let waits = std::fs::read_to_string(process.join("wchan")).unwrap_or_default();
        let args = std::fs::read(process.join("cmdline")).ok()?;
        let args = String::from_utf8_lossy(&args).replace('\0', " ");
        let args: String = args.chars().skip(60).take(150).collect();
        Some(format!(
            "\n    {} for {} ticks, in {waits}: {args}",
            fields[0], fields[11]
        ))
    });
    found.collect()
}

fn sorted(times: impl IntoIterator<Item = Duration>) -> String {
    let mut times: Vec<_> = times.into_iter().collect();
    times.sort();
    let at = |part: f64| {
        let index = ((times.len() as f64 * part) as usize).min(times.len().saturating_sub(1));
        times.get(index).copied().unwrap_or_default().as_secs_f64() * 1000.0
    };
    let (half, most, all) = (at(0.5), at(0.95), at(1.0));
    format!("median {half:.1} ms, 95 % below {most:.1} ms, longest {all:.1} ms")
}

async fn measure(
    player: Player,
    stage: Entity<Stage>,
    log: Log,
    tiles: usize,
    seconds: u64,
    length: Duration,
    cx: &mut AsyncApp,
) {
    let sleep = |time| cx.background_executor().timer(time);
    let has = |log: &Log, at: Duration, since: Instant| {
        let log = log.lock().unwrap();
        let mut seen: Vec<usize> = log
            .iter()
            .filter(|(when, time, _)| *when >= since && *time == at)
            .flat_map(|(.., tiles)| tiles.clone())
            .collect();
        seen.sort_unstable();
        seen.dedup();
        let last = log
            .iter()
            .filter(|(when, ..)| *when >= since)
            .map(|seen| seen.0)
            .max();
        (seen.len() == tiles).then_some(last).flatten()
    };
    let opened = Instant::now();
    while log
        .lock()
        .unwrap()
        .iter()
        .map(|seen| seen.2.len())
        .sum::<usize>()
        < tiles
    {
        sleep(Duration::from_millis(5)).await;
        if opened.elapsed() > Duration::from_secs(20) {
            println!("no pictures: {:?}", player.state());
            break;
        }
    }
    println!("first pictures: {} ms", opened.elapsed().as_millis());
    if opened.elapsed() > Duration::from_secs(2) {
        let log = log.lock().unwrap();
        for (when, at, tiles) in log.iter() {
            println!(
                "  {tiles:?} at {at:?} after {:?}",
                when.checked_duration_since(opened)
            );
        }
    }
    sleep(Duration::from_millis(1500)).await;

    log.lock().unwrap().clear();
    let (main, thread) = (busy("main"), busy("deck-player"));
    let start = Instant::now();
    player.play();
    while player.state().position.is_zero() && start.elapsed() < Duration::from_secs(20) {
        sleep(Duration::from_millis(1)).await;
    }
    println!(
        "play to the first sound: {} ms",
        start.elapsed().as_millis()
    );
    let start = Instant::now();
    let from = player.state().position;
    let end = Duration::from_secs(seconds).min(length.saturating_sub(Duration::from_millis(500)));
    let mut loading = 0;
    while start.elapsed() < end && player.state().is_playing {
        sleep(Duration::from_millis(20)).await;
        loading += usize::from(player.state().is_loading);
        if loading == 40 {
            println!("still loading: {:?}{}", player.state(), children());
        }
    }
    let passed = start.elapsed().as_secs_f64();
    let heard = player.state().position - from;
    println!(
        "played {:.2} s of the recording in {passed:.2} s",
        heard.as_secs_f64()
    );
    let state = player.state();
    println!(
        "loading {loading} times, reduced to {:?}, problems {:?}",
        state.reduced_fps, state.problems
    );
    let (moments, pictures) = {
        let handed = log.lock().unwrap();
        let playing = handed.iter().filter(|seen| seen.0 >= start);
        playing.fold((0_usize, 0), |(moments, pictures), seen| {
            (moments + 1, pictures + seen.2.len())
        })
    };
    println!(
        "handed over: {:.1} moments with {:.1} new pictures per second",
        moments as f64 / passed,
        pictures as f64 / passed
    );
    let share = |now: Duration, before: Duration| (now - before).as_secs_f64() / passed * 100.0;
    let per_moment = |now: Duration, before: Duration| {
        (now - before).as_secs_f64() * 1000.0 / moments.max(1) as f64
    };
    let (main_now, thread_now) = (busy("main"), busy("deck-player"));
    println!(
        "main thread: {:.0} % busy, {:.2} ms per moment; player: {:.0} % busy, {:.2} ms per moment",
        share(main_now, main),
        per_moment(main_now, main),
        share(thread_now, thread),
        per_moment(thread_now, thread)
    );
    stage.read_with(cx, |stage, _| {
        let drawn = stage.drawn.lock().unwrap();
        let playing: Vec<_> = drawn.iter().filter(|frame| frame.0 >= start).collect();
        println!(
            "drawn: {:.1} frames per second",
            playing.len() as f64 / passed
        );
        let between = playing.windows(2).map(|two| two[1].0 - two[0].0);
        println!("  from one to the next: {}", sorted(between));
        println!(
            "  layout and painting: {}",
            sorted(playing.iter().map(|frame| frame.1))
        );
        println!(
            "  taking new pictures: {}",
            sorted(stage.uploads.iter().copied())
        );
    });

    player.pause();
    sleep(Duration::from_millis(500)).await;
    let mut times = Vec::new();
    for n in 1..=12_u32 {
        // Whole sixtieths of a second all over the recording.
        let index = u64::from(n * 7 % 13) * (length.as_millis() as u64 * 60 / 1000 - 30) / 13 + 7;
        let at = deck_recorder::FrameRate::FPS_60.time_of(index);
        // It is told apart from the pictures before by the first new one of each video.
        let since = Instant::now();
        player.seek(at, Seek::Exact);
        loop {
            sleep(Duration::from_millis(1)).await;
            let state = player.state();
            let is_there = has(&log, at, since);
            if let Some(last) = is_there {
                times.push(last - since);
                break;
            }
            if since.elapsed() > Duration::from_secs(3) {
                println!("no pictures at {at:?}: {state:?}{}", children());
                break;
            }
        }
        sleep(Duration::from_millis(150)).await;
    }
    println!("exact pictures after a seek: {}", sorted(times));
    player.seek(length / 2, Seek::Exact);
    sleep(Duration::from_millis(1500)).await;
    for (name, step) in [("forward", 1), ("back", -1)] {
        // As fast as a key that is held down.
        let first = Instant::now();
        for _ in 0..80 {
            player.step(step);
            sleep(Duration::from_millis(33)).await;
        }
        sleep(Duration::from_millis(500)).await;
        let mut shown: Vec<_> = {
            let log = log.lock().unwrap();
            let new = log.iter().filter(|seen| seen.0 >= first);
            new.map(|seen| (seen.1, seen.0)).collect()
        };
        shown.dedup_by_key(|seen| seen.0);
        let since = shown
            .iter()
            .map(|seen| seen.1)
            .scan(first, |last, now| Some(now - std::mem::replace(last, now)));
        println!(
            "80 steps {name}, {} pictures, from one to the next: {}",
            shown.len(),
            sorted(since)
        );
    }
    let keys = (0..tiles).filter_map(|tile| player.key_pictures(tile));
    let keys: Vec<_> = keys.map(|keys| keys.pictures.len()).collect();
    println!("key pictures: {keys:?}");
    let since = Instant::now();
    player.seek(length / 5, Seek::Drag);
    sleep(Duration::from_millis(60)).await;
    let dragged = log.lock().unwrap().last().map(|seen| seen.0);
    println!(
        "picture while dragging: {:?}",
        dragged.and_then(|at| at.checked_duration_since(since))
    );
    let since = Instant::now();
    player.close();
    println!("closing: {} ms", since.elapsed().as_millis());
}

struct Printer;

impl log::Log for Printer {
    fn enabled(&self, data: &log::Metadata<'_>) -> bool {
        data.target().starts_with("deck_recorder") && data.level() <= log::Level::Debug
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            println!("  log: {}", record.args());
        }
    }

    fn flush(&self) {}
}

/// Whether sound can only go to the server that `private-pipewire.sh` started.
fn has_private_sound() -> bool {
    let private = std::env::var("PIPEWIRE_RUNTIME_DIR").unwrap_or_default();
    let server = std::env::var("PULSE_SERVER").unwrap_or_default();
    let socket = server.strip_prefix("unix:").unwrap_or_default();
    std::env::var_os("RIZZY_PRIVATE_PIPEWIRE").is_some()
        && std::env::var_os("ALSA_CONFIG_PATH").is_some_and(|path| path == "/dev/null")
        && !private.is_empty()
        && Path::new(socket).starts_with(&private)
        && Path::new(socket).exists()
}

fn main() -> Result<(), Box<dyn Error>> {
    log::set_logger(&Printer)?;
    log::set_max_level(log::LevelFilter::Debug);
    let mut args = std::env::args_os().skip(1);
    let folder = PathBuf::from(args.next().ok_or("which recording?")?);
    let how = match args
        .next()
        .and_then(|how| how.into_string().ok())
        .as_deref()
    {
        None | Some("images") => How::Images,
        Some("textures") => How::Textures,
        Some("nothing") => How::Nothing,
        Some("empty") => How::Empty,
        Some("flashes") => How::Flashes,
        Some(other) => return Err(format!("{other} is not one of the ways").into()),
    };
    let seconds = args
        .next()
        .and_then(|seconds| seconds.into_string().ok()?.parse().ok());
    let home = tempfile::tempdir()?;
    let app = Headless::prepare(home.path())?;
    let mut system = PlaybackSystem::system(&app.services);
    if !has_private_sound() {
        println!("no private audio session, so there is no sound");
        system.sound = Arc::new(|| Box::new(SilentOutput::new("Not in a private session.")));
    }
    let media = (system.media)()?;
    gpui_kit::application().run(move |cx| {
        cx.spawn(async move |cx| {
            let done = play(&folder, how, seconds.unwrap_or(8), media, &system, cx).await;
            if let Err(error) = done {
                eprintln!("{error}");
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    drop(app);
    Ok(())
}

async fn play(
    folder: &Path,
    how: How,
    seconds: u64,
    media: Arc<dyn Media>,
    system: &PlaybackSystem,
    cx: &mut AsyncApp,
) -> Result<(), Box<dyn Error>> {
    let start = Instant::now();
    let mut take = deck_recorder::takes::Take::load(folder, &Manifest::load(folder)?)?;
    let unreadable = take.measure(&*media, &deck_recorder::takes::Halt::default());
    println!(
        "measured in {} ms, not readable: {unreadable:?}",
        start.elapsed().as_millis()
    );
    let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(SIZE.0), px(SIZE.1)));
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        ..WindowOptions::default()
    };
    let log = Log::default();
    let (sender, receiver) = flume::unbounded::<Vec<(usize, New)>>();
    let view = TakeView::default();
    let shown = take.shown_tiles(&view);
    let stage = StageSize::new(SIZE.0, SIZE.1);
    let places = arrange(&take, &shown, &view, LayoutMode::Spiral, None, stage);
    let places: Vec<_> = places
        .iter()
        .map(|place| (shown[place.input], place.rect))
        .collect();
    let placed = places.clone();
    let (told, entity) = flume::bounded(1);
    let window = cx.update(|cx| {
        cx.open_window(options, move |window, cx| {
            println!("scale {}, {:?}", window.scale_factor(), window.gpu_specs());
            let handle = window.window_handle();
            let stage = cx.new(|cx| Stage {
                how,
                places: placed,
                pictures: BTreeMap::new(),
                old: Vec::new(),
                window: handle,
                drawn: Arc::default(),
                uploads: Vec::new(),
                _pictures: bridge::deliver(receiver, cx, |stage: &mut Stage, new, cx| {
                    stage.take(new, cx);
                }),
            });
            let _ = told.send(stage.clone());
            stage
        })
    });
    let window = window.await?;
    let scale = window.update(cx, |_, window, _| window.scale_factor())?;
    let handed = log.clone();
    let was_bright = AtomicBool::new(true);
    let on_pictures = move |shown: Shown| {
        let first = shown.pictures.iter().find(|(tile, _)| *tile == 0);
        if let Some((_, frame)) = first.filter(|_| how == How::Flashes) {
            let is_bright = frame.data()[0] > 128;
            if is_bright && !was_bright.swap(is_bright, Ordering::Relaxed) {
                let now = UNIX_EPOCH.elapsed().unwrap_or_default();
                println!(
                    "flash at {:.4}, in the recording at {:?}",
                    now.as_secs_f64(),
                    shown.at
                );
            }
            was_bright.store(is_bright, Ordering::Relaxed);
        }
        let tiles = shown.pictures.iter().map(|(tile, _)| *tile).collect();
        let pictures = shown.pictures.into_iter().filter_map(|(tile, frame)| {
            let new = match how {
                How::Images => New::Image(to_image(&frame)?),
                How::Textures => New::Frame(frame),
                How::Nothing | How::Empty | How::Flashes => return None,
            };
            Some((tile, new))
        });
        let pictures: Vec<_> = pictures.collect();
        handed
            .lock()
            .unwrap()
            .push((Instant::now(), shown.at, tiles));
        if !pictures.is_empty() {
            let _ = sender.send(pictures);
        }
    };
    let (length, count) = (take.length, places.len());
    let player = Player::open(
        media,
        Arc::new(take),
        system.sound.clone(),
        Box::new(on_pictures),
    )?;
    let rooms = places.iter().map(|(tile, rect)| {
        let side = |len: f32| (len * scale).round() as u32;
        (*tile, CanvasSize::new(side(rect.width), side(rect.height)))
    });
    player.set_view(PlayView {
        tiles: rooms.collect(),
        ..PlayView::default()
    });
    let stage = entity.recv()?;
    measure(player, stage, log, count, seconds, length, cx).await;
    Ok(())
}
