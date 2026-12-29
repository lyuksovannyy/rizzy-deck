//! Renders the viewer to PNG files without opening a window. The pictures, the film and the song in it are made up.
//!
//! ```sh
//! cargo run -p rizzy-deck --example viewer_screenshots -- docs/screenshots
//! ```

use deck_core::accent::Accent;
use deck_core::media::{PixelFormat, VideoFrame};
use deck_core::settings::{Appearance, Theme};
use deck_recorder::RecorderError;
use deck_recorder::takes::fake::{FakeFile, FakeMedia};
use deck_recorder::takes::{
    About, AboutSound, Halt, KeyAsk, Media, PictureAsk, PictureStream, Probe, SoundAsk,
    SoundStream, Stopper,
};
use gpui_kit::base::Root;
use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Focusable as _, HeadlessAppContext, MouseButton, Pixels,
    Size, Window, point, px, size,
};
use image::{ImageFormat, Rgba, RgbaImage};
use rizzy_deck::app;
use rizzy_deck::assets::Assets;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::viewer::ViewJob;
use rizzy_deck::services::{Backends, PlaybackSystem};
use rizzy_deck::viewer::ViewerView;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const WINDOW: Size<Pixels> = size(px(960.0), px(640.0));
const LARGE: Size<Pixels> = size(px(960.0), px(760.0));
const NARROW: Size<Pixels> = size(px(480.0), px(540.0));
const SMALLEST: Size<Pixels> = size(px(360.0), px(260.0));

/// An evening at a lake, as nobody has seen it.
fn landscape(width: u32, height: u32) -> RgbaImage {
    let (w, h) = (width as f32, height as f32);
    let ridge = |x: f32, seed: f32, rough: f32| {
        let wave = |f: f32, a: f32| (x * f + seed).sin() * a;
        (wave(5.0, 0.5) + wave(13.0, 0.25) + wave(31.0, 0.1) + wave(83.0, 0.04)) * rough
    };
    let sky = |y: f32| {
        let t = (y / 0.62).clamp(0.0, 1.0);
        [38.0 + 205.0 * t, 52.0 + 108.0 * t, 104.0 + 14.0 * t]
    };
    let scene = move |x: f32, y: f32| -> [f32; 3] {
        let (dx, dy) = ((x - 0.68) * w / h, y - 0.44);
        let far = (dx * dx + dy * dy).sqrt();
        for (level, seed, rough, color) in [
            (0.60, 9.0, 0.10, [34.0, 34.0, 58.0]),
            (0.53, 4.0, 0.13, [74.0, 62.0, 92.0]),
            (0.45, 1.0, 0.15, [128.0, 94.0, 116.0]),
        ] {
            if y > level - ridge(x, seed, rough) {
                return color;
            }
        }
        let mut color = sky(y);
        let light = if far < 0.05 {
            1.0
        } else {
            (0.05 / far).powf(1.6) * 0.8
        };
        for (channel, sun) in color.iter_mut().zip([255.0, 236.0, 190.0]) {
            *channel += (sun - *channel) * light;
        }
        color
    };
    RgbaImage::from_fn(width, height, |x, y| {
        let (x, y) = (x as f32 / w, y as f32 / h);
        let color = if y > 0.66 {
            // The water shows it again, darker and in waves.
            let depth = (y - 0.66) / 0.34;
            let wave = (y * 900.0 / (0.4 + depth)).sin() * 0.004 * (1.0 + depth);
            scene(x + wave, 0.66 - (y - 0.66) * 1.5).map(|channel| channel * (0.78 - depth * 0.3))
        } else {
            scene(x, y)
        };
        let [r, g, b] = color.map(|channel| channel.clamp(0.0, 255.0) as u8);
        Rgba([r, g, b, 255])
    })
}

/// A sign with nothing around it.
fn sign() -> RgbaImage {
    RgbaImage::from_fn(640, 640, |x, y| {
        let (dx, dy) = (x as f32 - 320.0, y as f32 - 320.0);
        let far = (dx * dx + dy * dy).sqrt();
        let ring = (1.0 - (far - 220.0).abs() / 60.0).clamp(0.0, 1.0);
        let alpha = (ring * 8.0).min(1.0) * 255.0;
        let turn = dy.atan2(dx) / std::f32::consts::TAU + 0.5;
        Rgba([
            (60.0 + 180.0 * turn) as u8,
            170,
            (230.0 - 150.0 * turn) as u8,
            alpha as u8,
        ])
    })
}

/// Files of the tests in which that evening is to be seen.
struct Film(FakeMedia);

/// The pictures, and what is drawn in each of them.
struct Evening(Box<dyn PictureStream>, Option<Vec<u8>>);

impl PictureStream for Evening {
    fn next(&mut self) -> Result<Option<VideoFrame>, RecorderError> {
        let Some(frame) = self.0.next()? else {
            return Ok(None);
        };
        let (width, height) = (frame.width(), frame.height());
        // Nothing moves in it.
        let pixels = self.1.get_or_insert_with(|| {
            let mut picture = landscape(width, height);
            for pixel in picture.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            picture.into_raw()
        });
        let format = PixelFormat::Bgra8;
        let drawn = VideoFrame::packed(width, height, format, pixels.clone(), frame.pts());
        Ok(Some(drawn?))
    }

    fn stopper(&self) -> Stopper {
        self.0.stopper()
    }
}

impl Media for Film {
    fn probe(&self, file: &Path, halt: &Halt) -> Result<Probe, RecorderError> {
        self.0.probe(file, halt)
    }

    fn pictures(&self, ask: &PictureAsk) -> Result<Box<dyn PictureStream>, RecorderError> {
        Ok(Box::new(Evening(self.0.pictures(ask)?, None)))
    }

    fn key_pictures(&self, ask: &KeyAsk) -> Result<Box<dyn PictureStream>, RecorderError> {
        Ok(Box::new(Evening(self.0.key_pictures(ask)?, None)))
    }

    fn sounds(&self, ask: &SoundAsk) -> Result<Box<dyn SoundStream>, RecorderError> {
        self.0.sounds(ask)
    }
}

/// The application with these files, and without an ffmpeg for pictures.
fn start(folder: &Path) -> Outcome<Headless> {
    let mut app = Headless::prepare(folder)?;
    let playback = app.backends().playback.ok_or("nothing is played")?;
    let media = app.media.clone();
    let missing = || RecorderError::FfmpegMissing {
        hint: String::new(),
    };
    let backends = Backends {
        playback: Some(PlaybackSystem {
            media: Arc::new(move || Ok(Arc::new(Film(media.clone())))),
            still: Arc::new(move |_, _, _| Err(missing().into())),
            ..playback
        }),
        ..app.backends()
    };
    app.run(backends)?;
    Ok(app)
}

fn main() -> Outcome {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    let headless = start(folder.path())?;
    let settings = headless.services.settings.clone();
    let look = |theme, accent| {
        settings.update::<Appearance>(|it| {
            (it.theme, it.accent, it.glass) = (theme, accent, false);
        })
    };
    look(Theme::Dark, Accent::Green)?;
    let pictures = folder.path().join("pictures");
    std::fs::create_dir(&pictures)?;
    let photo = pictures.join("Lake 7.png");
    // Large enough that it is drawn in pieces, and from a smaller copy.
    landscape(5000, 3100).save_with_format(&photo, ImageFormat::Png)?;
    for name in ["Lake 6.png", "Lake 8.png", "Lake 10.png", "Lake 11.png"] {
        landscape(40, 25).save(pictures.join(name))?;
    }
    let ring = pictures.join("Ring.png");
    sign().save(&ring)?;
    let drawing = pictures.join("Shapes.svg");
    std::fs::write(
        &drawing,
        "<svg xmlns='http://www.w3.org/2000/svg' width='48' height='48' viewBox='0 0 48 48'>\
         <rect x='6' y='6' width='36' height='36' rx='9' fill='#3b82f6'/>\
         <path d='M14 30 22 18 28 26 32 21 37 30Z' fill='#fff'/><circle cx='32' cy='15' r='3' \
         fill='#fde047'/></svg>",
    )?;
    let text = pictures.join("Letter.png");
    std::fs::write(&text, "Dear diary")?;
    let trip = folder.path().join("trip");
    std::fs::create_dir(&trip)?;
    for name in ["Lake 8.png", "Lake 10.png"] {
        landscape(40, 25).save(trip.join(name))?;
    }
    let photo_of_phone = trip.join("IMG_0042.heic");
    std::fs::write(&photo_of_phone, b"\0\0\0\x18ftypheic\0\0\0\0mif1heic")?;
    let film = trip.join("Lake 9.mkv");
    std::fs::write(&film, b"\x1a\x45\xdf\xa3")?;
    let sound = |language: &str, title: Option<&str>| AboutSound {
        title: title.map(str::to_owned),
        language: Some(language.to_owned()),
        is_default: false,
    };
    let about = About {
        sounds: vec![sound("eng", None), sound("ger", Some("Commentary"))],
        is_hdr: true,
        ..About::default()
    };
    let of_film = FakeFile {
        sounds: 2,
        end: Duration::from_secs(754),
        about,
        ..FakeFile::video(1920, 1080)
    };
    headless.media.add(&film, of_film);
    let music = folder.path().join("music");
    std::fs::create_dir(&music)?;
    let song = music.join("01 Low Tide.flac");
    for name in ["01 Low Tide.flac", "02 Slack Water.flac"] {
        std::fs::write(music.join(name), b"fLaC")?;
    }
    let of_song = FakeFile {
        end: Duration::from_secs(217),
        about: About {
            title: Some("Low Tide".into()),
            artist: Some("The Example Band".into()),
            album: Some("Made Up".into()),
            ..About::default()
        },
        ..FakeFile::sound()
    };
    headless.media.add(&song, of_song);

    let moves = folder.path().join("Waves.gif");
    let mut waves = Vec::new();
    let mut encoder = image::codecs::gif::GifEncoder::new(&mut waves);
    for _ in 0..2 {
        encoder.encode_frame(image::Frame::new(landscape(48, 27)))?;
    }
    drop(encoder);
    std::fs::write(&moves, waves)?;
    let of_moves = FakeFile {
        end: Duration::from_secs(20),
        about: About {
            is_gif: true,
            is_see_through: true,
            ..About::default()
        },
        ..FakeFile::video(480, 270)
    };
    headless.media.add(&moves, of_moves);

    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let (services, requests) = (headless.services.clone(), headless.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));

    let window = open(&mut cx, &photo)?;
    save(&mut cx, window, &out, "viewer")?;
    // The place where four pieces meet, much enlarged.
    let window = open(&mut cx, &photo)?;
    for key in ["1", "=", "=", "]"] {
        press(&mut cx, window, key)?;
    }
    save(&mut cx, window, &out, "viewer-zoomed")?;
    let window = open(&mut cx, &photo)?;
    right_click(&mut cx, window)?;
    save(&mut cx, window, &out, "viewer-menu")?;
    let window = open(&mut cx, &text)?;
    save(&mut cx, window, &out, "viewer-unknown")?;
    let window = open(&mut cx, &drawing)?;
    for _ in 0..9 {
        press(&mut cx, window, "=")?;
    }
    save(&mut cx, window, &out, "viewer-drawing")?;
    let window = open(&mut cx, &film)?;
    // Paused in the middle of it.
    press(&mut cx, window, "space")?;
    for _ in 0..12 {
        press(&mut cx, window, "right")?;
    }
    save(&mut cx, window, &out, "viewer-film")?;
    let window = open_in(&mut cx, &film, SMALLEST)?;
    press(&mut cx, window, "space")?;
    save(&mut cx, window, &out, "viewer-film-narrow")?;
    let window = open(&mut cx, &film)?;
    press(&mut cx, window, "space")?;
    right_click(&mut cx, window)?;
    save(&mut cx, window, &out, "viewer-film-menu")?;
    let window = open_in(&mut cx, &film, LARGE)?;
    press(&mut cx, window, "space")?;
    press(&mut cx, window, "e")?;
    for _ in 0..3 {
        press(&mut cx, window, "shift-right")?;
    }
    press(&mut cx, window, "i")?;
    press(&mut cx, window, "c")?;
    save(&mut cx, window, &out, "viewer-edit-film")?;
    let window = open_in(&mut cx, &moves, LARGE)?;
    press(&mut cx, window, "e")?;
    press(&mut cx, window, "c")?;
    press(&mut cx, window, "space")?;
    save(&mut cx, window, &out, "viewer-edit-gif")?;
    let window = open(&mut cx, &song)?;
    save(&mut cx, window, &out, "viewer-song")?;
    let window = open(&mut cx, &photo_of_phone)?;
    save(&mut cx, window, &out, "viewer-no-ffmpeg")?;
    let shots = trip.join("edited");
    std::fs::create_dir(&shots)?;
    let photo = shots.join("Lake 7.jpg");
    image::DynamicImage::from(landscape(3000, 1860))
        .into_rgb8()
        .save(&photo)?;
    let window = open(&mut cx, &photo)?;
    press(&mut cx, window, "e")?;
    save(&mut cx, window, &out, "viewer-edit")?;
    let window = open(&mut cx, &photo)?;
    press(&mut cx, window, "e")?;
    press(&mut cx, window, "c")?;
    click(&mut cx, window, "shape", 4)?;
    drag_corner(&mut cx, window)?;
    save(&mut cx, window, &out, "viewer-crop")?;
    let window = open_in(&mut cx, &photo, NARROW)?;
    press(&mut cx, window, "e")?;
    press(&mut cx, window, "c")?;
    save(&mut cx, window, &out, "viewer-crop-narrow")?;
    let window = open(&mut cx, &photo)?;
    press(&mut cx, window, "e")?;
    for _ in 0..2 {
        press(&mut cx, window, "]")?;
        press(&mut cx, window, rizzy_deck::mod_key!("s"))?;
        // Something large is written.
        for _ in 0..4 {
            draw(&mut cx, window)?;
        }
    }
    press(&mut cx, window, rizzy_deck::mod_key!("shift-s"))?;
    // The question fades in by this clock.
    cx.advance_clock(Duration::from_secs(1));
    save(&mut cx, window, &out, "viewer-save-as")?;
    let window = open(&mut cx, &photo)?;
    cx.update_window(window, |_, window, cx| window.click("show-versions", cx))?;
    press(&mut cx, window, "up")?;
    save(&mut cx, window, &out, "viewer-versions")?;
    let window = open(&mut cx, &photo)?;
    press(&mut cx, window, "e")?;
    right_click(&mut cx, window)?;
    save(&mut cx, window, &out, "viewer-edit-menu")?;
    let marked = shots.join("Lake 8.jpg");
    std::fs::copy(&photo, &marked)?;
    let window = open(&mut cx, &marked)?;
    press(&mut cx, window, "e")?;
    for (key, from, to) in [
        ("b", (0.12, 0.12), (0.34, 0.2)),
        ("r", (0.55, 0.2), (0.8, 0.4)),
        ("a", (0.3, 0.75), (0.53, 0.42)),
        ("t", (0.27, 0.8), (0.27, 0.8)),
    ] {
        press(&mut cx, window, key)?;
        drag_over(&mut cx, window, from, to)?;
    }
    cx.update_window(window, |_, window, cx| window.input("The way home", cx))?;
    save(&mut cx, window, &out, "viewer-marks")?;
    look(Theme::Light, Accent::Blue)?;
    cx.run_until_parked();
    let window = open(&mut cx, &photo)?;
    press(&mut cx, window, "e")?;
    press(&mut cx, window, "c")?;
    save(&mut cx, window, &out, "viewer-crop-light")?;
    let window = open(&mut cx, &ring)?;
    save(&mut cx, window, &out, "viewer-transparent-light")?;
    let window = open(&mut cx, &film)?;
    press(&mut cx, window, "space")?;
    save(&mut cx, window, &out, "viewer-film-light")
}

fn click(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    id: &'static str,
    at: usize,
) -> Outcome {
    cx.update_window(window, |_, window, cx| window.click((id, at), cx))?;
    draw(cx, window)
}

/// Drags from one place of the stage to another one, both as shares of it.
fn drag_over(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    from: (f32, f32),
    to: (f32, f32),
) -> Outcome {
    let stage = cx.update_window(window, |_, window, _| window.find("stage").bounds())?;
    let at = |(x, y)| stage.origin + point(stage.size.width * x, stage.size.height * y);
    cx.update_window(window, |_, window, cx| {
        window.pointer_move(at(from), None, cx);
        window.pointer_down(at(from), MouseButton::Left, cx);
        window.pointer_move(at(to), Some(MouseButton::Left), cx);
        window.pointer_up(at(to), MouseButton::Left, cx);
    })?;
    draw(cx, window)
}

/// Makes the crop smaller, and holds it.
fn drag_corner(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Outcome {
    let corner = cx.update_window(window, |_, window, _| {
        window.find("crop").bounds().bottom_right()
    })?;
    let to = corner - point(px(160.0), px(90.0));
    let left = Some(MouseButton::Left);
    cx.update_window(window, |_, window, cx| {
        window.pointer_move(corner, None, cx);
        window.pointer_down(corner, MouseButton::Left, cx);
        window.pointer_move(to, left, cx);
    })?;
    draw(cx, window)
}

fn right_click(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Outcome {
    cx.update_window(window, |_, window, cx| {
        let at = point(px(330.0), px(170.0));
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Right, cx);
        window.pointer_up(at, MouseButton::Right, cx);
    })?;
    Ok(())
}

fn open(cx: &mut HeadlessAppContext, file: &Path) -> Outcome<AnyWindowHandle> {
    open_in(cx, file, WINDOW)
}

fn open_in(
    cx: &mut HeadlessAppContext,
    file: &Path,
    size: Size<Pixels>,
) -> Outcome<AnyWindowHandle> {
    let items = ViewJob::of_files([file.to_owned()]).items;
    let window = cx.open_window(size, |window, cx| {
        let view = cx.new(|cx| ViewerView::new(items, window, cx));
        view.focus_handle(cx).focus(window, cx);
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    draw(cx, window.into())?;
    Ok(window.into())
}

fn press(cx: &mut HeadlessAppContext, window: AnyWindowHandle, key: &str) -> Outcome {
    cx.update_window(window, |_, window: &mut Window, cx| window.press(key, cx))?;
    draw(cx, window)
}

fn draw(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Outcome {
    for _ in 0..10 {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx: &mut App| window.render_frame(cx))?;
        // Pictures are read on threads of their own.
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

fn save(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path, name: &str) -> Outcome {
    draw(cx, window)?;
    let path = out.join(format!("{name}.png"));
    cx.capture_screenshot(window)?.save(&path)?;
    println!("{}", path.display());
    cx.update_window(window, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}
