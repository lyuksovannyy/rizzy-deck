//! Renders the viewer to PNG files without opening a window. The pictures in it are made up.
//!
//! ```sh
//! cargo run -p rizzy-deck --example viewer_screenshots -- docs/screenshots
//! ```

use deck_core::accent::Accent;
use deck_core::settings::{Appearance, Theme};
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
use rizzy_deck::viewer::ViewerView;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const WINDOW: Size<Pixels> = size(px(960.0), px(640.0));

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

fn main() -> Outcome {
    let out = std::env::args_os().nth(1);
    let out = PathBuf::from(out.unwrap_or_else(|| "docs/screenshots".into()));
    std::fs::create_dir_all(&out)?;
    let folder = tempfile::tempdir()?;
    let headless = Headless::start(folder.path())?;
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
    cx.update_window(window, |_, window, cx| {
        let at = point(px(330.0), px(170.0));
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Right, cx);
        window.pointer_up(at, MouseButton::Right, cx);
    })?;
    save(&mut cx, window, &out, "viewer-menu")?;
    let window = open(&mut cx, &text)?;
    save(&mut cx, window, &out, "viewer-unknown")?;
    let window = open(&mut cx, &drawing)?;
    for _ in 0..9 {
        press(&mut cx, window, "=")?;
    }
    save(&mut cx, window, &out, "viewer-drawing")?;
    look(Theme::Light, Accent::Blue)?;
    cx.run_until_parked();
    let window = open(&mut cx, &ring)?;
    save(&mut cx, window, &out, "viewer-transparent-light")
}

fn open(cx: &mut HeadlessAppContext, file: &Path) -> Outcome<AnyWindowHandle> {
    let items = ViewJob::of_files([file.to_owned()]).items;
    let window = cx.open_window(WINDOW, |window, cx| {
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
