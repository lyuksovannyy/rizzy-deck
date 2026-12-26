//! Renders the emoji picker to PNG files without opening a window, and says how it draws.
//!
//! ```sh
//! cargo run -p rizzy-deck --example emoji_screenshots -- docs/screenshots
//! ```
//!
//! With `--measure` instead of a folder it scrolls through everything and prints what a frame costs.
//! Build it with `--release` for that.

use deck_core::accent::Accent;
use deck_core::paths::Paths;
use deck_core::settings::{Appearance, SettingsStore, Theme};
use deck_emoji::Catalog;
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Entity, HeadlessAppContext, Pixels, Render, Size,
    Window, WindowTextSystem, px, size,
};
use rizzy_deck::assets::Assets;
use rizzy_deck::emoji::{Coverage, EmojiPicker, Place, look};
use rizzy_deck::pages::emoji::EmojiPage;
use rizzy_deck::services::Services;
use rizzy_deck::shell::MainWindow;
use rizzy_deck::{app, mod_key, pages};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Outcome<T = ()> = Result<T, Box<dyn Error>>;

const POPUP: Size<Pixels> = size(px(750.0), px(480.0));
const NARROW: Size<Pixels> = size(px(420.0), px(480.0));
const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));

fn main() -> Outcome {
    let argument = std::env::args_os().nth(1);
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    // Native Shell runs its engine on a thread of its own.
    cx.allow_parking();
    let settings = SettingsStore::in_memory();
    cx.update(|cx| {
        let (services, requests) = Services::new(Paths::with_root("/nowhere"), settings.clone());
        services.register_section::<rizzy_deck::services::EmojiSettings>();
        app::install(services, requests, cx);
    });
    let look = |cx: &mut HeadlessAppContext, theme, accent| -> Outcome {
        settings.set(&Appearance {
            theme,
            accent,
            glass: false,
            ..Default::default()
        })?;
        cx.run_until_parked();
        Ok(())
    };
    look(&mut cx, Theme::Dark, Accent::Green)?;
    let measures = argument.as_ref().is_some_and(|it| it == "--measure");
    if measures {
        measure_meanwhile(&mut cx)?;
    }
    let began = Instant::now();
    cx.update(Coverage::find);
    while !cx.update(|cx| Coverage::is_known(cx)) {
        std::thread::sleep(Duration::from_millis(2));
        cx.run_until_parked();
    }
    let gaps = cx.update(|cx| Coverage::gaps(cx));
    let missing = &gaps.missing;
    let entries = Catalog::get().entries();
    println!(
        "looked at the fonts for {} entries in {:?}, {} are missing, {} only there as emojis",
        entries.len(),
        began.elapsed(),
        missing.len(),
        gaps.doubled.len()
    );
    let mut names: Vec<_> = missing.iter().map(|index| &entries[*index]).collect();
    names.sort_by_key(|entry| entry.text());
    for entry in names.iter().take(20) {
        println!("  {} ({})", entry.name, entry.text().escape_unicode());
    }

    if measures {
        return measure(&mut cx);
    }
    let out = argument.map_or_else(|| "docs/screenshots".into(), PathBuf::from);
    std::fs::create_dir_all(&out)?;

    popup(&mut cx, &out, "emoji-top", POPUP, "", &[])?;
    // Something was used before from here on.
    cx.update(|cx| {
        let used = [
            "🎉", "👍", "❤️", "😂", "🔥", "→", "🚀", "👀", "✨", "😅", "™", "🙏",
        ];
        Services::global(cx).emoji.clone().update(|usage| {
            for text in used.iter().rev() {
                usage.record(text);
            }
            for _ in 0..3 {
                usage.record("🎉");
            }
        });
    });
    popup(&mut cx, &out, "emoji-recent", POPUP, "", &[])?;
    popup(
        &mut cx,
        &out,
        "emoji-tab",
        POPUP,
        "",
        &["tab", "tab", "tab"],
    )?;
    category(&mut cx, &out, "emoji-category", POPUP, "food", 300.0)?;
    category(&mut cx, &out, "emoji-symbols", POPUP, "arrows", 0.0)?;
    category(&mut cx, &out, "emoji-kaomoji", POPUP, "kaomoji", 0.0)?;
    category(&mut cx, &out, "emoji-spaces", POPUP, "punctuation", 0.0)?;
    category(&mut cx, &out, "emoji-greek", POPUP, "greek", 0.0)?;
    category(&mut cx, &out, "emoji-enclosed", POPUP, "enclosed", 0.0)?;
    category(&mut cx, &out, "emoji-technical", POPUP, "symbols", 1000.0)?;
    // Just before the title of the next category takes the place of the one above the list.
    category(
        &mut cx,
        &out,
        "emoji-title-pushed",
        POPUP,
        "currency",
        238.0,
    )?;
    popup(&mut cx, &out, "emoji-search", POPUP, "heart", &["right"])?;
    popup(
        &mut cx,
        &out,
        "emoji-skin-tones",
        POPUP,
        "wave",
        &["alt-enter", "right", "right"],
    )?;
    let two = &["alt-enter", "down", "right"];
    popup(&mut cx, &out, "emoji-two-people", POPUP, "handshake", two)?;
    popup(
        &mut cx,
        &out,
        "emoji-style-hello-world",
        POPUP,
        "hello world",
        &[],
    )?;
    let further = &["pagedown", "pagedown", "pagedown"];
    popup(
        &mut cx,
        &out,
        "emoji-style-more",
        POPUP,
        "hello world",
        further,
    )?;
    popup(&mut cx, &out, "emoji-style-123", POPUP, "123", &[])?;
    let several = &["shift-enter", "right", "shift-enter", "right"];
    popup(&mut cx, &out, "emoji-several", POPUP, "party", several)?;
    let text = "hello 2026";
    popup(&mut cx, &out, "emoji-style-digits", POPUP, text, &[])?;
    let nothing = "~~~~??";
    popup(&mut cx, &out, "emoji-nothing", POPUP, nothing, &[])?;
    let eight = &["shift-enter", "down"].repeat(8);
    popup(&mut cx, &out, "emoji-many", POPUP, "hello world", eight)?;
    popup(&mut cx, &out, "emoji-narrow", NARROW, "", &[])?;
    let eight = &["shift-enter", "right"].repeat(8);
    popup(&mut cx, &out, "emoji-narrow-many", NARROW, "party", eight)?;
    let surfing = "woman surfing";
    popup(&mut cx, &out, "emoji-narrow-variants", NARROW, surfing, &[])?;
    page(&mut cx, &out, "emoji-page", false)?;
    page(&mut cx, &out, "emoji-settings", true)?;
    look(&mut cx, Theme::Dark, Accent::Purple)?;
    popup(&mut cx, &out, "emoji-purple", POPUP, "", &["down", "right"])?;
    look(&mut cx, Theme::Light, Accent::Blue)?;
    popup(&mut cx, &out, "emoji-light", POPUP, "", &[])?;
    popup(
        &mut cx,
        &out,
        "emoji-style-light",
        POPUP,
        "hello",
        &[mod_key!("end")],
    )?;
    println!("{}", out.display());
    Ok(())
}

/// The picker as it is in its window, after typing `query` and pressing `keys`.
fn popup(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    query: &str,
    keys: &[&str],
) -> Outcome {
    let (picker, window) = open(cx, size, |window, cx| {
        EmojiPicker::new(Place::Popup, window, cx)
    })?;
    cx.update_window(window, |_, window, cx| {
        picker.update(cx, |picker, cx| {
            picker.focus(window, cx);
            if !query.is_empty() {
                picker.set_query(query, window, cx);
            }
        });
    })?;
    draw(cx, window)?;
    for key in keys {
        cx.update_window(window, |_, window, cx| window.press(key, cx))?;
        draw(cx, window)?;
    }
    save(cx, window, out, name)
}

/// The picker at a category, scrolled on from there.
fn category(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    id: &str,
    further: f32,
) -> Outcome {
    let (picker, window) = open(cx, size, |window, cx| {
        EmojiPicker::new(Place::Popup, window, cx)
    })?;
    cx.update_window(window, |_, window, cx| {
        picker.update(cx, |picker, cx| {
            picker.focus(window, cx);
            picker.jump(id, window, cx);
        });
    })?;
    draw(cx, window)?;
    if further > 0.0 {
        picker.update(cx, |picker, cx| picker.scroll_by(px(further), cx));
    }
    save(cx, window, out, name)
}

fn page(cx: &mut HeadlessAppContext, out: &Path, name: &str, settings: bool) -> Outcome {
    let entry = pages::find("emoji").ok_or("no such page")?;
    let (view, window) = open(cx, WINDOW, move |window, cx| {
        MainWindow::new(entry, window, cx)
    })?;
    cx.update_window(window, |_, window, cx| {
        let page = view.read(cx).current_view();
        if let Some(Ok(page)) = page.map(|page| page.downcast::<EmojiPage>())
            && settings
        {
            page.update(cx, |page, cx| page.show_settings(window, cx));
        }
    })?;
    save(cx, window, out, name)
}

fn open<V: Render>(
    cx: &mut HeadlessAppContext,
    size: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut gpui_kit::Context<V>) -> V + 'static,
) -> Outcome<(Entity<V>, AnyWindowHandle)> {
    let mut entity = None;
    let window = cx.open_window(size, |window, cx| {
        let view = cx.new(|cx| build(window, cx));
        entity = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    let window = window.into();
    draw(cx, window)?;
    Ok((entity.ok_or("the window has no view")?, window))
}

fn draw(cx: &mut HeadlessAppContext, window: AnyWindowHandle) -> Outcome {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update_window(window, |_, window, cx: &mut App| window.render_frame(cx))?;
    }
    Ok(())
}

fn save(cx: &mut HeadlessAppContext, window: AnyWindowHandle, out: &Path, name: &str) -> Outcome {
    draw(cx, window)?;
    let image = cx.capture_screenshot(window)?;
    image.save(out.join(format!("{name}.png")))?;
    cx.update_window(window, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}

/// Draws the picker while a thread looks at the fonts for the first time, as in the application,
/// and prints how long frames have to wait for it: both need the same fonts.
fn measure_meanwhile(cx: &mut HeadlessAppContext) -> Outcome {
    let text_system = cx.update(|cx| cx.text_system().clone());
    let began = Instant::now();
    // Not drawn by `open`, which would let the application look at the fonts itself.
    let window = cx.open_window(POPUP, |window, cx| {
        let view = cx.new(|cx| EmojiPicker::new(Place::Popup, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))?;
    println!("the first frame of the first picker: {:?}", began.elapsed());
    let looking = std::thread::spawn(move || {
        let text_system = WindowTextSystem::new(text_system);
        let began = Instant::now();
        let mut calls: Vec<_> = Catalog::get()
            .entries()
            .iter()
            .map(|entry| {
                let began = Instant::now();
                look(entry.text(), entry.kind, &text_system);
                (began.elapsed(), entry.name)
            })
            .collect();
        let all = began.elapsed();
        calls.sort();
        calls.reverse();
        calls.truncate(5);
        (all, calls)
    });
    let mut waits = Vec::new();
    while !looking.is_finished() {
        let began = Instant::now();
        cx.update_window(window.into(), |_, window, cx| window.render_frame(cx))?;
        waits.push(began.elapsed());
        std::thread::sleep(Duration::from_millis(8));
    }
    let (all, calls) = looking.join().map_err(|_| "the thread panicked")?;
    waits.sort();
    waits.reverse();
    println!("looked at the fonts in {all:?}, longest: {calls:?}");
    let (count, longest) = (waits.len(), &waits[..waits.len().min(5)]);
    println!("{count} frames meanwhile, longest: {longest:?}");
    cx.update_window(window.into(), |_, window, _| window.remove_window())?;
    Ok(())
}

/// Scrolls through the whole list, twice, and prints how long a frame takes. The first time glyphs
/// are shaped that were never seen.
fn measure(cx: &mut HeadlessAppContext) -> Outcome {
    let began = Instant::now();
    let (picker, window) = open(cx, POPUP, |window, cx| {
        EmojiPicker::new(Place::Popup, window, cx)
    })?;
    println!("opened and drawn 3 times in {:?}", began.elapsed());
    for pass in ["the first time", "again"] {
        let mut frames = Vec::new();
        let category = |cx: &mut HeadlessAppContext| {
            picker.read_with(cx, |picker, _| picker.current_category())
        };
        cx.update_window(window, |_, window, cx| {
            picker.update(cx, |picker, cx| picker.jump("smileys", window, cx));
        })?;
        draw(cx, window)?;
        while category(cx) != Some("kaomoji") {
            picker.update(cx, |picker, cx| picker.scroll_by(px(120.0), cx));
            cx.run_until_parked();
            let began = Instant::now();
            cx.update_window(window, |_, window, cx| window.render_frame(cx))?;
            frames.push(began.elapsed());
            if frames.len() > 5000 {
                return Err("the end did not come".into());
            }
        }
        frames.sort();
        let at = |share: f64| frames[((frames.len() - 1) as f64 * share) as usize];
        println!(
            "{pass}: {} frames, median {:?}, 95 % {:?}, 99 % {:?}, longest {:?}",
            frames.len(),
            at(0.5),
            at(0.95),
            at(0.99),
            at(1.0)
        );
    }
    let mut typed = Vec::new();
    for query in ["h", "he", "hea", "heart", "red heart", "hello world", "123"] {
        let began = Instant::now();
        cx.update_window(window, |_, window, cx| {
            picker.update(cx, |picker, cx| picker.set_query(query, window, cx));
            window.render_frame(cx);
        })?;
        typed.push(format!("{query:?} {:?}", began.elapsed()));
    }
    println!("search and frame: {}", typed.join(", "));
    Ok(())
}
