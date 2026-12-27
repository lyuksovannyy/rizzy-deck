//! Selecting a part of the screen. The screen is a made-up picture in which blue counts the columns and
//! green the rows, and no window is shown.

use deck_capture::{CaptureError, Still, StillRequest};
use deck_core::media::{PixelFormat, VideoFrame};
use deck_core::platform::PlatformError;
use deck_vision::picture::Picture;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, InputEvent as _, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, TestAppContext, VisualTestContext, Window,
    WindowHandle, point, px, size,
};
use rizzy_deck::pages::ai::AiPage;
use rizzy_deck::services::Request;
use rizzy_deck::services::headless::{Headless, settle};
use rizzy_deck::shell::{self, AreaPicker, PickError, Wanted};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

type Answer = Result<Option<Picture>, PickError>;

/// What came of a selection, once something has.
#[derive(Clone, Default)]
struct Outcome(Rc<RefCell<Option<Answer>>>);

impl Outcome {
    fn is_there(&self) -> bool {
        self.0.borrow().is_some()
    }

    fn take(&self) -> Answer {
        self.0.borrow_mut().take().expect("an answer")
    }
}

struct Stage<'a> {
    cx: &'a mut TestAppContext,
    app: Headless,
    _folder: tempfile::TempDir,
}

impl<'a> Stage<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Headless::start(folder.path()).unwrap();
        app.install(cx);
        Self {
            cx,
            app,
            _folder: folder,
        }
    }

    fn pick(&mut self) -> Outcome {
        let outcome = Outcome::default();
        let answer = outcome.clone();
        self.cx.update(|cx| {
            let task = shell::pick(Wanted::Text, cx);
            cx.spawn(async move |_| *answer.0.borrow_mut() = Some(task.await))
                .detach();
        });
        outcome
    }

    /// Waits, with the clock of the application going on.
    fn until(&mut self, what: &str, done: impl Fn(&mut TestAppContext) -> bool) {
        settle(self.cx, what, |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            cx.run_until_parked();
            done(cx)
        });
    }

    /// Asks for a selection and waits for the window, which is as large as this.
    fn open(&mut self, width: f32, height: f32) -> (Outcome, WindowHandle<AreaPicker>) {
        let outcome = self.pick();
        self.until("the selection opening", |cx| picker(cx).is_some());
        let window = picker(self.cx).unwrap();
        (self.cx).simulate_window_resize(window.into(), size(px(width), px(height)));
        self.act(window, |window, _| window.activate_window());
        (outcome, window)
    }

    fn act<T>(
        &mut self,
        window: impl Into<AnyWindowHandle>,
        act: impl FnOnce(&mut Window, &mut App) -> T,
    ) -> T {
        let window = window.into();
        let result = self.cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            act(window, cx)
        });
        self.cx.run_until_parked();
        result.unwrap()
    }

    fn answer(&mut self, outcome: &Outcome) -> Answer {
        self.until("an answer", |_| outcome.is_there());
        assert!(picker(self.cx).is_none(), "the window is still there");
        outcome.take()
    }
}

fn picker(cx: &TestAppContext) -> Option<WindowHandle<AreaPicker>> {
    (cx.windows().into_iter()).find_map(|window| window.downcast::<AreaPicker>())
}

fn press(at: Point<Pixels>, button: MouseButton, window: &mut Window, cx: &mut App) {
    let down = MouseDownEvent {
        button,
        position: at,
        modifiers: Default::default(),
        click_count: 1,
        first_mouse: false,
    };
    window.dispatch_event(down.to_platform_input(), cx);
}

fn move_to(at: Point<Pixels>, held: Option<MouseButton>, window: &mut Window, cx: &mut App) {
    let moved = MouseMoveEvent {
        position: at,
        pressed_button: held,
        modifiers: Default::default(),
    };
    window.dispatch_event(moved.to_platform_input(), cx);
    window.render_frame(cx);
}

fn release(at: Point<Pixels>, window: &mut Window, cx: &mut App) {
    let up = MouseUpEvent {
        button: MouseButton::Left,
        position: at,
        modifiers: Default::default(),
        click_count: 1,
    };
    window.dispatch_event(up.to_platform_input(), cx);
}

fn drag(from: (f32, f32), to: (f32, f32), window: &mut Window, cx: &mut App) {
    let at = |(x, y): (f32, f32)| point(px(x), px(y));
    press(at(from), MouseButton::Left, window, cx);
    move_to(at(to), Some(MouseButton::Left), window, cx);
    release(at(to), window, cx);
}

/// The size, and the column and the row of the first pixel.
fn part(picture: &Picture) -> (u32, u32, u8, u8) {
    let first = &picture.frame().data()[..2];
    (picture.width(), picture.height(), first[0], first[1])
}

#[gpui_kit::test]
fn a_dragged_rectangle_is_cut_out_of_the_picture(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    // As large as the picture, half as large, as with a scale of 200 %, and of 125 %.
    for scale in [1.0_f32, 2.0, 1.25] {
        let (outcome, window) = stage.open(640.0 / scale, 360.0 / scale);
        let at = move |x: f32, y: f32| (x / scale, y / scale);
        // Upwards and to the left.
        stage.act(window, |window, cx| {
            drag(at(100.0, 80.0), at(20.0, 30.0), window, cx);
        });
        let picture = stage.answer(&outcome).unwrap().unwrap();
        assert_eq!(part(&picture), (80, 50, 20, 30), "{scale}");
    }
    let all = StillRequest {
        hide_own_windows: true,
        can_pick_area: true,
    };
    assert_eq!(stage.app.screens.stills(), [all; 3]);
}

#[gpui_kit::test]
fn a_picture_of_another_shape_is_fitted(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    // Bars of 140 above and below.
    let (outcome, window) = stage.open(640.0, 640.0);
    stage.act(window, |window, cx| {
        drag((10.0, 5.0), (30.0, 5.5), window, cx);
        drag((10.0, 5.0), (60.0, 100.0), window, cx);
    });
    assert!(!outcome.is_there(), "nothing is in the bar");
    stage.act(window, |window, cx| {
        drag((10.0, 100.0), (60.0, 190.0), window, cx);
    });
    let picture = stage.answer(&outcome).unwrap().unwrap();
    assert_eq!(part(&picture), (50, 50, 10, 0));
}

#[gpui_kit::test]
fn the_size_is_shown_and_the_hint_goes_out_of_the_way(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (outcome, window) = stage.open(320.0, 180.0);
    let bounds = |window: &mut Window, id: &'static str| -> Option<Bounds<Pixels>> {
        window.try_find(id).map(|found| found.bounds())
    };
    stage.act(window, |window, cx| {
        assert!(bounds(window, "area-hint").is_some() && bounds(window, "area-size").is_none());
        press(point(px(10.0), px(20.0)), MouseButton::Left, window, cx);
        move_to(
            point(px(200.0), px(60.0)),
            Some(MouseButton::Left),
            window,
            cx,
        );
        assert!(bounds(window, "area-hint").is_none());
        let below = bounds(window, "area-size").unwrap();
        assert!(
            below.top() > px(60.0) && below.right() <= px(200.0),
            "{below:?}"
        );
        // At the lower edge it is in the selection, and at the left one it is all there.
        move_to(
            point(px(200.0), px(179.0)),
            Some(MouseButton::Left),
            window,
            cx,
        );
        assert!(bounds(window, "area-size").unwrap().bottom() < px(179.0));
        move_to(
            point(px(2.0), px(60.0)),
            Some(MouseButton::Left),
            window,
            cx,
        );
        assert!(bounds(window, "area-size").unwrap().left() >= px(0.0));
    });
    let selected = stage.act(window, |window, cx| {
        let view = window.root::<AreaPicker>().flatten().unwrap();
        view.read(cx).selected(window)
    });
    let selected = selected.unwrap();
    assert_eq!((selected.width, selected.height), (16, 80));

    // The button was let go of where the window did not hear of it.
    stage.act(window, |window, cx| {
        move_to(point(px(90.0), px(90.0)), None, window, cx);
        assert!(bounds(window, "area-hint").is_some());
    });
    // A click, and hardly more than that.
    stage.act(window, |window, cx| {
        drag((50.0, 50.0), (50.0, 50.0), window, cx);
        drag((50.0, 50.0), (53.0, 90.0), window, cx);
        window.render_frame(cx);
        assert!(bounds(window, "area-hint").is_some());
    });
    assert!(!outcome.is_there() && picker(stage.cx).is_some());
}

#[gpui_kit::test]
fn enter_takes_the_whole_screen(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (outcome, window) = stage.open(500.0, 500.0);
    stage.act(window, |window, cx| window.press("enter", cx));
    let picture = stage.answer(&outcome).unwrap().unwrap();
    assert_eq!(part(&picture), (640, 360, 0, 0));
}

#[gpui_kit::test]
fn there_are_many_ways_to_change_ones_mind(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    for how in [
        "escape",
        "in a drag",
        "right click",
        "focus",
        "hide",
        "system",
    ] {
        let (outcome, window) = stage.open(640.0, 360.0);
        let corner = point(px(10.0), px(10.0));
        match how {
            "escape" => stage.act(window, |window, cx| window.press("escape", cx)),
            "in a drag" => stage.act(window, |window, cx| {
                press(corner, MouseButton::Left, window, cx);
                move_to(
                    point(px(90.0), px(90.0)),
                    Some(MouseButton::Left),
                    window,
                    cx,
                );
                window.press("escape", cx);
            }),
            "right click" => stage.act(window, |window, cx| {
                press(corner, MouseButton::Right, window, cx);
            }),
            "focus" => {
                VisualTestContext::from_window(window.into(), stage.cx).deactivate_window();
            }
            "hide" => stage.app.services.request(Request::HideAll),
            _ => stage.act(window, |window, _| window.remove_window()),
        }
        let answer = stage.answer(&outcome).unwrap();
        assert_eq!(answer, None, "{how}");
    }
}

#[gpui_kit::test]
fn an_area_from_the_desktop_needs_no_window(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let frame = VideoFrame::packed(
        2,
        1,
        PixelFormat::Bgra8,
        vec![9, 8, 7, 255, 6, 5, 4, 255],
        Duration::ZERO,
    );
    stage.app.screens.put_still(Ok(Still {
        is_area: true,
        ..Still::of_screen(frame.unwrap(), None)
    }));
    let outcome = stage.pick();
    let picture = stage.answer(&outcome).unwrap().unwrap();
    assert_eq!(part(&picture), (2, 1, 9, 8));
}

#[gpui_kit::test]
fn a_no_is_silent_and_a_fault_is_not(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let mut answer = |error: CaptureError| {
        stage.app.screens.put_still(Err(error));
        let outcome = stage.pick();
        stage.answer(&outcome)
    };
    for no in [CaptureError::Cancelled, CaptureError::Dismissed] {
        assert_eq!(answer(no).unwrap(), None);
    }
    let denied = CaptureError::PermissionDenied {
        what: "the screen".into(),
        hint: "allow it".into(),
    };
    let unsupported = PlatformError::unsupported("Taking a picture of the screen", "later");
    for fault in [denied, unsupported.into()] {
        let text = fault.to_string();
        assert_eq!(answer(fault).unwrap_err().to_string(), text);
    }
}

#[gpui_kit::test]
fn a_new_selection_takes_the_place_of_the_last(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    let (first, _) = stage.open(640.0, 360.0);
    let second = stage.pick();
    stage.until("the first one ending", |_| first.is_there());
    assert_eq!(first.take().unwrap(), None);
    stage.until("the second one opening", |cx| picker(cx).is_some());
    let window = picker(stage.cx).unwrap();
    stage.act(window, |window, cx| window.press("enter", cx));
    assert!(stage.answer(&second).unwrap().is_some());

    // Given up while the desktop still asks: nothing opens when it is done.
    stage.app.screens.hold_still(true);
    let taken = stage.app.screens.stills().len();
    let outcome = stage.pick();
    let screens = stage.app.screens.clone();
    stage.until("the question", |_| screens.stills().len() > taken);
    stage.app.services.request(Request::HideAll);
    stage.cx.run_until_parked();
    screens.hold_still(false);
    assert_eq!(stage.answer(&outcome).unwrap(), None);
}

#[gpui_kit::test]
fn popups_go_and_the_main_window_stays_in_the_picture(cx: &mut TestAppContext) {
    let mut stage = Stage::new(cx);
    stage.app.open_page::<AiPage>(stage.cx);
    stage.app.services.request(Request::TogglePalette);
    stage.until("the palette", |cx| cx.windows().len() == 2);
    let (outcome, _) = stage.open(640.0, 360.0);
    assert_eq!(
        stage.cx.windows().len(),
        2,
        "the main one and the selection"
    );
    let shown = StillRequest {
        hide_own_windows: false,
        can_pick_area: true,
    };
    assert_eq!(stage.app.screens.stills(), [shown]);
    // The next popup would be under it.
    stage.app.services.request(Request::TogglePalette);
    let answer = stage.answer(&outcome).unwrap();
    assert_eq!(answer, None);
}
