//! Renders radial menus and their editor to PNG files without opening a window.
//!
//! ```sh
//! cargo run -p rizzy-deck --example radial_screenshots -- docs/screenshots
//! ```
//!
//! The overlay is the application's own, in front of pretended desktops, as the renderer has no
//! real one. No menu is opened, so nothing takes the mouse.

use deck_core::accent::Accent;
use deck_core::command::{Command, Invocation};
use deck_core::settings::{Appearance as Look, Theme};
use deck_radial::{Icon, RadialItem, RadialMenu, RadialPage as Page, RadialSettings, Slots};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::*;
use rizzy_deck::app;
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::Page as _;
use rizzy_deck::pages::radial::overlay::OverlayView;
use rizzy_deck::pages::radial::{EditorSettings, Panel, RadialPage};
use rizzy_deck::services::Services;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::radial::{Aimed, OpenMenu};
use rizzy_deck::shell::MainWindow;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

const WINDOW: Size<Pixels> = size(px(1080.0), px(720.0));
const SMALLEST: Size<Pixels> = size(px(820.0), px(520.0));
const OVERLAY: Size<Pixels> = size(px(520.0), px(440.0));

fn main() -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(
        std::env::args_os()
            .nth(1)
            .unwrap_or_else(|| "docs/screenshots".into()),
    );
    std::fs::create_dir_all(&out)?;
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.allow_parking();
    let folder = tempfile::tempdir()?;
    let headless = Headless::start(folder.path())?;
    let (services, requests) = (headless.services.clone(), headless.requests.clone());
    cx.update(|cx| app::install(services, requests, cx));
    let wear = |cx: &mut HeadlessAppContext, look: Look| -> Result<(), Box<dyn Error>> {
        headless.services.settings.set(&look)?;
        cx.run_until_parked();
        Ok(())
    };
    let look = |theme, accent| Look {
        theme,
        accent,
        glass: false,
        reduce_motion: true,
        ..Default::default()
    };

    wear(&mut cx, look(Theme::Dark, Accent::Green))?;
    let nine = many(9);
    overlay(
        &mut cx,
        &out,
        "radial-2",
        &many(2),
        0,
        Some(0),
        Desktop::Dark,
    )?;
    overlay(
        &mut cx,
        &out,
        "radial-5",
        &many(5),
        0,
        Some(3),
        Desktop::Dark,
    )?;
    overlay(&mut cx, &out, "radial-9", &nine, 0, Some(1), Desktop::Dark)?;
    overlay(
        &mut cx,
        &out,
        "radial-idle",
        &voices(),
        0,
        None,
        Desktop::Dark,
    )?;
    overlay(
        &mut cx,
        &out,
        "radial-light-behind",
        &voices(),
        1,
        Some(0),
        Desktop::Light,
    )?;
    // One turn of the wheel after `radial-2`: the pointer still means the item above it.
    let mut twelve = voices();
    for number in 4..=12 {
        let slots = ITEMS[..5].iter().map(|it| Some(item(*it)));
        twelve.pages.push(page(&format!("Board {number}"), slots));
    }
    overlay(
        &mut cx,
        &out,
        "radial-pages",
        &twelve,
        3,
        Some(0),
        Desktop::Dark,
    )?;
    wear(&mut cx, look(Theme::Dark, Accent::Purple))?;
    overlay(
        &mut cx,
        &out,
        "radial-purple",
        &voices(),
        0,
        Some(6),
        Desktop::Busy,
    )?;
    wear(&mut cx, look(Theme::Light, Accent::Blue))?;
    overlay(
        &mut cx,
        &out,
        "radial-light-theme",
        &voices(),
        0,
        Some(2),
        Desktop::Busy,
    )?;

    wear(&mut cx, look(Theme::Dark, Accent::Green))?;
    editor(&mut cx, &out, "radial-editor-first", WINDOW, |_, _, _| {})?;
    let store = headless.services.radial.store()?;
    let (mut stream, quick) = (voices(), many(9));
    stream.shortcut = Some("Ctrl+Alt+R".parse()?);
    store.edit(|library| {
        library.add_menu(stream)?;
        library.add_menu(quick)
    })?;
    // Each window goes on where the last one was closed.
    editor_then(
        &mut cx,
        &out,
        "radial-editor-list",
        WINDOW,
        |window, cx| window.press("escape", cx),
        open_first,
    )?;
    editor(
        &mut cx,
        &out,
        "radial-editor-menu",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
        },
    )?;
    editor_then(
        &mut cx,
        &out,
        "radial-editor-menu-scrolled",
        WINDOW,
        |window, cx| {
            let far = ScrollDelta::Pixels(point(px(0.0), px(-2000.0)));
            window.scroll("menu-settings", far, cx);
        },
        open_first,
    )?;
    let shortcut = |keys: &str| -> Result<(), Box<dyn Error>> {
        let keys = keys.parse()?;
        store.edit(|library| {
            let id = library.menus[0].id.clone();
            library.set_shortcut(&id, Some(keys))
        })?;
        Ok(())
    };
    shortcut("Ctrl+Alt+Shift+Super+F12")?;
    editor(
        &mut cx,
        &out,
        "radial-editor-long-shortcut",
        SMALLEST,
        open_first,
    )?;
    shortcut("Ctrl+N")?;
    editor(
        &mut cx,
        &out,
        "radial-editor-replaced-keys",
        SMALLEST,
        open_first,
    )?;
    shortcut("Ctrl+Alt+R")?;
    editor(
        &mut cx,
        &out,
        "radial-editor",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
            page.select_slot(6, window, cx);
        },
    )?;
    editor(
        &mut cx,
        &out,
        "radial-editor-actions",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
            page.select_slot(3, window, cx);
        },
    )?;
    editor(
        &mut cx,
        &out,
        "radial-editor-icons",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
            page.select_slot(0, window, cx);
            page.show(Panel::Icons, window, cx);
        },
    )?;
    editor(
        &mut cx,
        &out,
        "radial-editor-center",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
            page.select_center(window, cx);
        },
    )?;
    editor(
        &mut cx,
        &out,
        "radial-editor-narrow",
        SMALLEST,
        |page, window, cx| {
            open_first(page, window, cx);
        },
    )?;
    editor(
        &mut cx,
        &out,
        "radial-editor-small",
        SMALLEST,
        |page, window, cx| {
            page.select_slot(1, window, cx);
        },
    )?;
    let large = Look {
        ui_scale: 1.5,
        ..look(Theme::Dark, Accent::Green)
    };
    wear(&mut cx, large)?;
    editor(
        &mut cx,
        &out,
        "radial-editor-large-scale",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
        },
    )?;
    editor_then(
        &mut cx,
        &out,
        "radial-editor-large-scale-list",
        WINDOW,
        |window, cx| window.press("escape", cx),
        open_first,
    )?;
    editor_then(
        &mut cx,
        &out,
        "radial-editor-large-scale-menu",
        WINDOW,
        |window, cx| {
            window.press("escape", cx);
            window.render_frame(cx);
            window.press("enter", cx);
        },
        open_first,
    )?;
    wear(&mut cx, look(Theme::Light, Accent::Blue))?;
    editor(
        &mut cx,
        &out,
        "radial-editor-light",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
            page.select_slot(2, window, cx);
        },
    )?;
    wear(&mut cx, look(Theme::Dark, Accent::Green))?;
    editor(
        &mut cx,
        &out,
        "radial-editor-undo",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
            page.select_slot(1, window, cx);
            page.remove_item(cx);
        },
    )?;
    // The keyboard is on an action with a long name, once the name has moved to its end.
    let handler: deck_core::command::CommandHandler = Arc::new(|_: &Invocation| Ok(()));
    let long = Command::new(
        "example.long",
        "Switch the stream to the camera with the picture of the game beside it",
    )
    .with_category("Recorder");
    headless.services.commands.register(long, handler);
    // The setting alone would follow the system, which nobody asks here.
    cx.update(|cx| cx.set_reduce_motion(false));
    let find_long: fn(&mut Window, &mut App) = |window, cx| window.input("switch the stream", cx);
    editor_later(
        &mut cx,
        &out,
        "radial-editor-long-action",
        WINDOW,
        find_long,
        Duration::from_millis(4500),
        |page, window, cx| {
            open_first(page, window, cx);
            page.select_slot(3, window, cx);
        },
    )?;
    cx.update(|cx| cx.set_reduce_motion(true));
    let update = (headless.services.settings)
        .update::<EditorSettings>(|editor| editor.panel_width = Some(440.0));
    update?;
    editor(
        &mut cx,
        &out,
        "radial-editor-wide-panel",
        WINDOW,
        |page, window, cx| {
            open_first(page, window, cx);
            page.select_slot(3, window, cx);
        },
    )?;
    headless
        .services
        .settings
        .update::<EditorSettings>(|editor| editor.panel_width = None)?;
    println!("{}", out.display());
    Ok(())
}

/// Opens the settings of the first menu.
fn open_first(page: &mut RadialPage, window: &mut Window, cx: &mut Context<RadialPage>) {
    let library = Services::global(cx).radial.library();
    if let Some(menu) = library.menus.first() {
        page.open_menu(&menu.id, window, cx);
    }
}

/// The main window with the editor, and what somebody did there.
fn editor(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    act: impl FnOnce(&mut RadialPage, &mut Window, &mut Context<RadialPage>) + 'static,
) -> Result<(), Box<dyn Error>> {
    editor_then(cx, out, name, size, |_, _| {}, act)
}

/// [`editor`], with something done in the window afterwards.
fn editor_then(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    then: fn(&mut Window, &mut App),
    act: impl FnOnce(&mut RadialPage, &mut Window, &mut Context<RadialPage>) + 'static,
) -> Result<(), Box<dyn Error>> {
    editor_later(cx, out, name, size, then, Duration::ZERO, act)
}

/// [`editor_then`], and this long after that.
fn editor_later(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    then: fn(&mut Window, &mut App),
    wait: Duration,
    act: impl FnOnce(&mut RadialPage, &mut Window, &mut Context<RadialPage>) + 'static,
) -> Result<(), Box<dyn Error>> {
    let entry = rizzy_deck::pages::find(RadialPage::ID).ok_or("the page is not listed")?;
    shoot(cx, out, name, size, then, wait, move |window, cx| {
        let main = MainWindow::new(entry, window, cx);
        if let Some(Ok(page)) = main
            .current_view()
            .map(|page| page.downcast::<RadialPage>())
        {
            page.update(cx, |page, cx| act(page, window, cx));
        }
        main
    })
}

/// What is behind the ring.
#[derive(Clone, Copy)]
enum Desktop {
    Dark,
    Light,
    Busy,
}

const ITEMS: [(&str, &str); 9] = [
    ("Stop sounds", "volume-x"),
    ("Airhorn", "megaphone"),
    ("Record", "circle-dot"),
    ("Save replay", "rewind"),
    ("Mute", "mic-off"),
    ("Next scene", "clapperboard"),
    ("Camera", "webcam"),
    ("Deep voice", "audio-lines"),
    ("Applause", "hand-metal"),
];

fn item((label, icon): (&str, &str)) -> RadialItem {
    RadialItem::new(label, Invocation::new("palette.toggle"))
        .with_icon(Icon::Lucide(icon.to_owned()))
}

fn page(name: &str, items: impl IntoIterator<Item = Option<RadialItem>>) -> Page {
    let mut page = Page::new(name);
    let slots: Vec<_> = items.into_iter().collect();
    if let Ok(slots) = Slots::try_from(slots) {
        page.slots = slots;
    }
    page
}

fn menu(name: &str, pages: Vec<Page>) -> RadialMenu {
    let mut menu = RadialMenu::new(name);
    menu.initial_page = pages[0].id.clone();
    menu.pages = pages;
    menu
}

fn many(count: usize) -> RadialMenu {
    let items = ITEMS.into_iter().take(count).map(|it| Some(item(it)));
    menu("Quick actions", vec![page("", items)])
}

/// Three pages with holes, a disabled item, an emoji, a long label and a color.
fn voices() -> RadialMenu {
    let emoji = |label: &str, emoji: &str| {
        RadialItem::new(label, Invocation::new("palette.toggle"))
            .with_icon(Icon::Emoji(emoji.to_owned()))
    };
    let mut off = item(("Studio light", "lamp-desk"));
    off.enabled = false;
    let orange = item(ITEMS[2]).with_color(deck_core::color::Rgb::new(240, 120, 60));
    let sounds = page(
        "Sounds",
        [
            Some(item(ITEMS[1])),
            Some(emoji("Drum roll", "🥁")),
            Some(orange),
            None,
            Some(off),
            None,
            Some(item(("Sad trombone, slowed down", "music-2"))),
            Some(item(ITEMS[0])),
        ],
    );
    let scenes = page("Scenes", ITEMS[5..8].iter().map(|it| Some(item(*it))));
    menu("Stream", vec![sounds, scenes, page("Voices", [None, None])])
}

struct InFrontOf {
    desktop: Desktop,
    overlay: Entity<OverlayView>,
}

impl Render for InFrontOf {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (ground, line) = match self.desktop {
            Desktop::Dark => (rgb(0x0c0d10), rgb(0x1c2028)),
            Desktop::Light => (rgb(0xffffff), rgb(0xe4e7ec)),
            Desktop::Busy => (rgb(0xf0c83c), rgb(0x1e78dc)),
        };
        let lines = (0..16).map(|index| {
            div()
                .absolute()
                .left(px(20.0 + (index % 3) as f32 * 26.0))
                .top(px(14.0 + index as f32 * 27.0))
                .w(px(300.0 + (index * 53 % 170) as f32))
                .h(px(12.0))
                .bg(line)
        });
        div()
            .size_full()
            .relative()
            .bg(ground)
            .children(lines)
            .child(div().absolute().size_full().child(self.overlay.clone()))
    }
}

fn overlay(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    menu: &RadialMenu,
    page: usize,
    highlighted: Option<usize>,
    desktop: Desktop,
) -> Result<(), Box<dyn Error>> {
    let open = OpenMenu {
        session: 0,
        menu: Arc::new(RadialSettings::default().prepare(menu, 1.0)),
        page,
        aimed: Aimed {
            page,
            highlighted,
            ..Default::default()
        },
        shows_cursor: true,
        placement: Default::default(),
        needs_pointer: false,
    };
    shoot(
        cx,
        out,
        name,
        OVERLAY,
        |_, _| {},
        Duration::ZERO,
        move |_, cx| InFrontOf {
            desktop,
            overlay: cx.new(|_| OverlayView::of(&open, None)),
        },
    )
}

fn shoot<V: Render>(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    size: Size<Pixels>,
    then: fn(&mut Window, &mut App),
    wait: Duration,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) -> Result<(), Box<dyn Error>> {
    let window = cx.open_window(size, |window, cx| {
        let view = cx.new(|cx| build(window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    })?;
    let handle = window.into();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| then(window, cx))?;
    let frames = |cx: &mut HeadlessAppContext| -> Result<(), Box<dyn Error>> {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update_window(handle, |_, window, cx| window.render_frame(cx))?;
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    };
    frames(cx)?;
    if !wait.is_zero() {
        cx.advance_clock(wait);
        frames(cx)?;
    }
    cx.capture_screenshot(handle)?
        .save(out.join(format!("{name}.png")))?;
    cx.update_window(handle, |_, window, _| window.remove_window())?;
    cx.run_until_parked();
    Ok(())
}
