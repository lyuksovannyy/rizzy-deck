//! Renders the cursor of radial menus at fixed times of its motion, several to a PNG file, and
//! measures what a frame costs.
//!
//! ```sh
//! cargo run -p rizzy-deck --example radial_cursor -- docs/screenshots
//! ```
//!
//! The overlay is the application's own. A session without a mouse says what is pointed at, and the
//! clock only runs when it is told to.

use deck_core::accent::Accent;
use deck_core::command::Invocation;
use deck_core::settings::Appearance as Look;
use deck_radial::{
    Icon, Point, RadialItem, RadialMenu, RadialPage, RadialSession, RadialSettings, SessionEvent,
    Slots,
};
use gpui_kit::base::Root;
use gpui_kit::*;
use image::RgbaImage;
use rizzy_deck::app;
use rizzy_deck::assets::Assets;
use rizzy_deck::pages::radial::overlay::OverlayView;
use rizzy_deck::services::headless::Headless;
use rizzy_deck::services::radial::{Aimed, OpenMenu};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

type Done = Result<(), Box<dyn Error>>;

/// How long a frame of a fast screen is shown.
const FRAME: Duration = Duration::from_millis(8);
const PICTURE: Size<Pixels> = size(px(380.0), px(404.0));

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

/// What happens in a strip of pictures.
enum Step {
    /// The pointer goes there: this many degrees clockwise from the top, and this far.
    To(f64, f64),
    /// The same, in the frame after the last one.
    Next(f64, f64),
    /// The wheel turns by a notch.
    Wheel,
    /// Time passes, in milliseconds.
    Wait(u64),
    /// A picture is taken.
    Take(&'static str),
}
use Step::{Next, Take, To, Wait, Wheel};

fn menu(slots: usize) -> RadialMenu {
    let item = |(label, icon): (&str, &str)| {
        RadialItem::new(label, Invocation::new("palette.toggle"))
            .with_icon(Icon::Lucide(icon.to_owned()))
    };
    let page = |items: Vec<Option<RadialItem>>| {
        let mut page = RadialPage::new("");
        if let Ok(slots) = Slots::try_from(items) {
            page.slots = slots;
        }
        page
    };
    let mut items: Vec<_> = ITEMS.iter().take(slots).map(|it| Some(item(*it))).collect();
    if slots == 8 {
        // An empty one and one that cannot be picked.
        items[3] = None;
        if let Some(item) = &mut items[5] {
            item.enabled = false;
        }
    }
    let next = ITEMS.iter().rev().take(slots).map(|it| Some(item(*it)));
    let next = page(next.collect());
    let mut menu = RadialMenu::new("Quick actions");
    menu.pages = vec![page(items)];
    if slots == 8 {
        menu.pages.push(next);
    }
    menu.initial_page = menu.pages[0].id.clone();
    menu
}

struct Scene {
    is_bright: bool,
    caption: SharedString,
    overlay: Entity<OverlayView>,
}

impl Render for Scene {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let (ground, line, ink) = if self.is_bright {
            (rgb(0xffffff), rgb(0xe4e7ec), rgb(0x202020))
        } else {
            (rgb(0x0c0d10), rgb(0x1c2028), rgb(0xd0d0d0))
        };
        let lines = (0..15).map(|index| {
            div()
                .absolute()
                .left(px(8.0 + (index % 3) as f32 * 20.0))
                .top(px(10.0 + index as f32 * 25.0))
                .w(px(230.0 + (index * 53 % 100) as f32))
                .h(px(10.0))
                .bg(line)
        });
        div()
            .size_full()
            .relative()
            .bg(ground)
            .children(lines)
            .child(
                div()
                    .absolute()
                    .w_full()
                    .h(px(380.0))
                    .child(self.overlay.clone()),
            )
            .child(
                div()
                    .absolute()
                    .bottom(px(6.0))
                    .w_full()
                    .text_center()
                    .text_size(px(13.0))
                    .text_color(ink)
                    .child(self.caption.clone()),
            )
    }
}

/// An overlay, and the session it shows.
struct Stage {
    window: WindowHandle<Root>,
    scene: Entity<Scene>,
    session: RadialSession,
    started: Instant,
}

impl Stage {
    fn new(
        cx: &mut HeadlessAppContext,
        menu: &RadialMenu,
        is_bright: bool,
        shows_cursor: bool,
    ) -> Result<Self, Box<dyn Error>> {
        let settings = RadialSettings::default();
        let shown = settings.prepare(menu, 1.0);
        let started = Instant::now();
        let mut session = RadialSession::new(shown.clone(), 0, settings.session_options());
        session.handle(SessionEvent::Opened { origin: None }, started);
        let open = OpenMenu {
            session: 0,
            menu: Arc::new(shown),
            page: 0,
            aimed: Aimed::default(),
            shows_cursor,
            placement: Default::default(),
            needs_pointer: false,
        };
        let mut made = None;
        let window = cx.open_window(PICTURE, |window, cx| {
            let scene = cx.new(|cx| Scene {
                is_bright,
                caption: "".into(),
                overlay: cx.new(|_| OverlayView::of(&open, None)),
            });
            made = Some(scene.clone());
            cx.new(|cx| Root::new(scene, window, cx))
        })?;
        cx.simulate_window_scale_factor_change(window.into(), 1.0);
        let mut this = Self {
            window,
            scene: made.ok_or("no window")?,
            session,
            started,
        };
        // The ring has appeared.
        this.draw(cx)?;
        this.wait(cx, 200)?;
        Ok(this)
    }

    fn draw(&mut self, cx: &mut HeadlessAppContext) -> Done {
        use gpui_kit::test::TestWindowExt as _;
        cx.run_until_parked();
        cx.update_window(self.window.into(), |_, window, cx| window.render_frame(cx))?;
        Ok(())
    }

    fn wait(&mut self, cx: &mut HeadlessAppContext, ms: u64) -> Done {
        cx.advance_clock(Duration::from_millis(ms));
        self.draw(cx)
    }

    fn tell(&mut self, cx: &mut HeadlessAppContext, event: SessionEvent) {
        self.session.handle(event, self.started);
        let aimed = Aimed {
            session: 0,
            page: self.session.page_index(),
            highlighted: self.session.highlighted(),
            pointer: self.session.pointer(),
            is_blocked: self.session.is_blocked(),
        };
        let overlay = cx.update(|cx| self.scene.read(cx).overlay.clone());
        cx.update(|cx| overlay.update(cx, |overlay, cx| overlay.show(aimed, 1, cx)));
    }

    fn point(&mut self, cx: &mut HeadlessAppContext, degrees: f64, far: f64) -> Done {
        let to = Point::at_angle(degrees.to_radians(), far);
        let by = to - self.session.pointer();
        self.tell(cx, SessionEvent::PointerBy(by));
        self.draw(cx)
    }

    fn close(self, cx: &mut HeadlessAppContext) -> Done {
        cx.update_window(self.window.into(), |_, window, _| window.remove_window())?;
        cx.run_until_parked();
        Ok(())
    }
}

/// Plays the steps, and puts the pictures next to each other.
fn sheet(
    cx: &mut HeadlessAppContext,
    out: &Path,
    name: &str,
    mut stage: Stage,
    steps: &[Step],
) -> Done {
    let mut pictures = Vec::new();
    for step in steps {
        match step {
            To(degrees, far) => stage.point(cx, *degrees, *far)?,
            Next(degrees, far) => {
                cx.advance_clock(FRAME);
                stage.point(cx, *degrees, *far)?;
            }
            Wheel => {
                stage.tell(cx, SessionEvent::Scrolled(1.0));
                stage.draw(cx)?;
            }
            Wait(ms) => stage.wait(cx, *ms)?,
            Take(caption) => {
                let caption = SharedString::from(*caption);
                cx.update(|cx| {
                    stage.scene.update(cx, |scene, cx| {
                        scene.caption = caption;
                        cx.notify();
                    });
                });
                stage.draw(cx)?;
                pictures.push(cx.capture_screenshot(stage.window.into())?);
            }
        }
    }
    stage.close(cx)?;
    let (width, height) = pictures[0].dimensions();
    let count = pictures.len() as u32;
    let columns = if count.is_multiple_of(4) { 4 } else { 3 };
    let mut sheet = RgbaImage::new(width * columns, height * count.div_ceil(columns));
    for (index, picture) in (0..).zip(&pictures) {
        let at = (index % columns * width, index / columns * height);
        image::imageops::replace(&mut sheet, picture, at.0.into(), at.1.into());
    }
    sheet.save(out.join(format!("radial-cursor-{name}.png")))?;
    Ok(())
}

/// What the main thread does for a frame, while the pointer goes around the ring.
fn measure(cx: &mut HeadlessAppContext) -> Done {
    use gpui_kit::test::TestWindowExt as _;
    let mut stage = Stage::new(cx, &menu(9), false, true)?;
    for is_moving in [false, true] {
        let mut times = Vec::new();
        for frame in 0..600 {
            if is_moving && frame % 12 == 0 {
                // Now and then through the middle, so that every kind of motion is there.
                let far = if frame % 60 == 0 { 10.0 } else { 100.0 };
                stage.point(cx, f64::from(frame / 12) * 40.0, far)?;
            }
            cx.advance_clock(Duration::from_micros(8333));
            cx.run_until_parked();
            let took = cx.update_window(stage.window.into(), |_, window, cx| {
                let started = Instant::now();
                window.render_frame(cx);
                started.elapsed()
            })?;
            times.push(took);
        }
        times.sort();
        let all: Duration = times.iter().sum();
        let what = if is_moving { "moving" } else { "resting" };
        println!(
            "{what}: {:?} on average, {:?} at the 99th percentile, {:?} at most",
            all / 600,
            times[593],
            times[599]
        );
    }
    stage.close(cx)
}

fn main() -> Done {
    let argument = std::env::args_os().nth(1);
    let out = PathBuf::from(argument.unwrap_or_else(|| "docs/screenshots".into()));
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
    let wear = |cx: &mut HeadlessAppContext, accent, reduce_motion| -> Done {
        headless.services.settings.set(&Look {
            accent,
            reduce_motion,
            glass: false,
            ..Default::default()
        })?;
        cx.run_until_parked();
        Ok(())
    };
    wear(&mut cx, Accent::Green, false)?;
    let cx = &mut cx;

    // The easing passes these parts of the way at these times of 120 ms: 11, 25, 44 and 120. The
    // first 8 of them have passed in the frame that shows the pick.
    let stage = Stage::new(cx, &menu(8), false, true)?;
    let morph = [
        Take("in the middle"),
        To(20.0, 27.0),
        Take("before the edge of the dead zone"),
        Next(38.0, 48.0),
        Take("the frame of the pick: 8 ms"),
        Wait(3),
        Take("25 %: 11 ms"),
        Wait(14),
        Take("50 %: 25 ms"),
        Wait(19),
        Take("75 %: 44 ms"),
        Wait(36),
        Take("96 %: 80 ms"),
        Wait(40),
        Take("100 %: 120 ms"),
    ];
    sheet(cx, &out, "morph", stage, &morph)?;

    let stage = Stage::new(cx, &menu(8), false, true)?;
    let back = [
        To(270.0, 90.0),
        Wait(200),
        Take("on a tile"),
        To(280.0, 24.0),
        Wait(8),
        Take("back in the middle: 8 ms"),
        Wait(24),
        Take("32 ms"),
        Wait(68),
        Take("100 ms"),
    ];
    sheet(cx, &out, "return", stage, &back)?;

    let stage = Stage::new(cx, &menu(9), false, true)?;
    let glide = [
        To(40.0, 100.0),
        Wait(200),
        Take("resting"),
        Next(80.0, 100.0),
        Take("to the neighbour: 8 ms"),
        Wait(8),
        Take("16 ms"),
        Wait(16),
        Take("32 ms"),
        Wait(24),
        Take("56 ms"),
        Wait(33),
        Take("89 ms"),
    ];
    sheet(cx, &out, "glide", stage, &glide)?;

    let stage = Stage::new(cx, &menu(8), false, true)?;
    let across = [
        To(45.0, 100.0),
        Wait(200),
        Take("resting"),
        Next(180.0, 100.0),
        Take("over an empty slot: 8 ms"),
        Wait(8),
        Take("16 ms"),
        Wait(12),
        Take("28 ms"),
        Wait(16),
        Take("44 ms"),
        Wait(66),
        Take("110 ms"),
    ];
    sheet(cx, &out, "across", stage, &across)?;

    // As a hand flicks from one tile to the opposite one.
    let stage = Stage::new(cx, &menu(9), false, true)?;
    let through = [
        To(40.0, 60.0),
        Wait(200),
        Take("resting on Airhorn"),
        Next(40.0, 20.0),
        Take("into the middle: 8 ms"),
        Next(220.0, 20.0),
        Take("16 ms"),
        Next(235.0, 60.0),
        Take("now to Camera: 0 ms"),
        Wait(8),
        Take("8 ms"),
        Wait(8),
        Take("16 ms"),
        Wait(16),
        Take("32 ms"),
        Wait(80),
        Take("landed"),
    ];
    sheet(cx, &out, "through", stage, &through)?;

    let stage = Stage::new(cx, &menu(9), false, true)?;
    let retarget = [
        To(0.0, 100.0),
        Wait(200),
        To(120.0, 100.0),
        Wait(16),
        Take("on its way to Save replay"),
        To(320.0, 100.0),
        Take("now to Applause: 0 ms"),
        Wait(8),
        Take("8 ms"),
        Wait(16),
        Take("24 ms"),
        To(10.0, 20.0),
        Take("now to the middle: 0 ms"),
        Wait(12),
        Take("12 ms"),
        To(80.0, 60.0),
        Wait(16),
        Take("now to Record: 16 ms"),
        Wait(120),
        Take("landed"),
    ];
    sheet(cx, &out, "retarget", stage, &retarget)?;

    let stage = Stage::new(cx, &menu(8), false, true)?;
    let blocked = [
        To(0.0, 100.0),
        Wait(200),
        Take("on a tile"),
        Next(225.0, 100.0),
        Take("to a disabled one: 8 ms"),
        Wait(8),
        Take("16 ms"),
        Wait(16),
        Take("32 ms"),
        Wait(120),
        Take("landed: not picked"),
        To(135.0, 127.0),
        Wait(120),
        Take("over an empty slot"),
    ];
    sheet(cx, &out, "disabled", stage, &blocked)?;

    let stage = Stage::new(cx, &menu(8), false, true)?;
    let page = [
        To(90.0, 100.0),
        Wait(200),
        Take("first page"),
        Wheel,
        Wait(20),
        Take("the wheel: 20 ms"),
        Wait(40),
        Take("60 ms"),
        Wait(120),
        Take("second page"),
    ];
    sheet(cx, &out, "page", stage, &page)?;

    // Every frame of a fast screen, upwards over the texts in the middle.
    let frames = [
        Take("in the middle"),
        Next(0.0, 48.0),
        Take("8 ms"),
        Wait(8),
        Take("16 ms"),
        Wait(8),
        Take("24 ms"),
        Wait(8),
        Take("32 ms"),
        Wait(8),
        Take("40 ms"),
        Wait(8),
        Take("48 ms"),
        Wait(80),
        Take("landed"),
    ];
    for (name, accent) in [("texts", Accent::Purple), ("texts-yellow", Accent::Yellow)] {
        wear(cx, accent, false)?;
        let stage = Stage::new(cx, &menu(8), false, true)?;
        sheet(cx, &out, name, stage, &frames)?;
    }
    wear(cx, Accent::Green, false)?;
    let stage = Stage::new(cx, &menu(1), false, true)?;
    sheet(cx, &out, "1", stage, &frames)?;

    let tour = [
        Take("in the middle"),
        Next(0.0, 60.0),
        Wait(17),
        Take("50 %"),
        Wait(120),
        Take("on the first"),
        To(178.0, 60.0),
        Wait(24),
        Take("on the way"),
    ];
    for (name, slots) in [("2", 2), ("5", 5), ("9", 9)] {
        let stage = Stage::new(cx, &menu(slots), false, true)?;
        sheet(cx, &out, name, stage, &tour)?;
    }
    let stage = Stage::new(cx, &menu(5), true, true)?;
    sheet(cx, &out, "light-behind", stage, &tour)?;
    let stage = Stage::new(cx, &menu(5), false, false)?;
    sheet(cx, &out, "off", stage, &tour)?;
    wear(cx, Accent::Orange, false)?;
    let stage = Stage::new(cx, &menu(5), false, true)?;
    sheet(cx, &out, "orange", stage, &tour)?;

    wear(cx, Accent::Green, true)?;
    let stage = Stage::new(cx, &menu(8), false, true)?;
    let reduced = [
        Take("in the middle"),
        Next(45.0, 100.0),
        Take("picked: 8 ms"),
        Wait(8),
        Take("16 ms"),
        Wait(16),
        Take("24 ms"),
        Wait(36),
        Take("60 ms"),
        Next(180.0, 100.0),
        Take("another one: 8 ms"),
        Wait(16),
        Take("24 ms"),
        Wait(36),
        Take("60 ms"),
    ];
    sheet(cx, &out, "reduced-motion", stage, &reduced)?;

    wear(cx, Accent::Green, false)?;
    measure(cx)?;
    println!("{}", out.display());
    Ok(())
}
