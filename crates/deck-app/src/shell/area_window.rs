//! Asks the user for a part of the screen, for reading text or a code in it.
//!
//! [`pick`] takes a picture of the screen the user is at and shows it in a window over that screen, dimmed,
//! for the user to drag a rectangle on. Where the desktop has a tool of its own for that, it is used
//! instead and no window opens. The picture stays in memory, and only the part that was selected goes on.
//!
//! | System | The window |
//! |---|---|
//! | Wayland with layers (KDE Plasma, Hyprland, Sway, COSMIC) | a layer above everything, on the screen that the picture is of, with the keyboard to itself |
//! | Wayland without (GNOME) | a window in full screen, on the screen that the desktop chooses |
//! | X11 | a window in full screen, as a popup would never get the keyboard. Not run yet |
//! | Windows, macOS | a popup as large as the screen. Not run on these yet |
//!
//! The picture is fitted into the window, and what is selected is found through the place where it was
//! drawn. So neither the scale of the screen matters, nor whether the picture is of several screens.

use super::{
    APP_ID, Shell, Slot, camera_window, clipboard_window, emoji_window, give_back, palette_window,
    scan_window, screen_window,
};
use crate::builtin_keys::{BuiltinKey, CANCEL_AREA, WHOLE_SCREEN, Where};
use crate::services::input::HAND_OVER;
use crate::services::{MediaError, OwnWindow, Services};
use crate::theme::{ActiveTokens as _, Tokens, radius, text, u};
use crate::ui::Keycaps;
use deck_capture::{FADED, ScreenPlace, StillRequest};
use deck_core::flume::{self, Sender};
use deck_core::media::VideoFrame;
use deck_vision::Area;
use deck_vision::picture::{Picture, PictureError};
use deck_vision::selection::Drawn;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::sync::Arc;
use std::time::Duration;

/// How long the desktop may take, with the time of the user for its questions.
const PATIENCE: Duration = Duration::from_secs(120);
/// The longest side of a texture that every graphics card takes.
const TILE: u32 = 8192;
/// The line around a selection, which covers nothing of it.
const LINE: f32 = 2.0;
/// The room between a selection and its size, and what that is high, in design pixels.
const LABEL_GAP: f32 = 6.0;
const LABEL_HEIGHT: f32 = 24.0;

/// What the user is to select.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    /// A text.
    Text,
    /// A QR code or a barcode.
    Code,
}

impl Wanted {
    fn hint(self) -> &'static str {
        match self {
            Self::Text => "Drag over the text",
            Self::Code => "Drag over the code",
        }
    }
}

/// Why there is nothing to read from. A user who has changed their mind is no error, see [`pick`].
#[derive(Debug, thiserror::Error)]
pub enum PickError {
    /// There is no picture of the screen.
    #[error(transparent)]
    Screen(#[from] MediaError),
    /// The picture cannot be used.
    #[error(transparent)]
    Picture(#[from] PictureError),
    /// The picture could not be shown, or not be taken for a reason of this program.
    #[error("{0}")]
    Failed(String),
}

/// A selection that the user is asked for.
pub(super) struct Picking {
    id: u64,
    window: Option<WindowHandle<AreaPicker>>,
    /// While the window is there: nothing that is typed is read.
    unread: Option<OwnWindow>,
}

/// Lets the user select a part of the screen, and returns it. `None` if they changed their mind, which
/// includes that they refused the desktop's question or asked for another selection. Closes the popups
/// first, since they would be in the picture. The window in which a song is recognized stays, like a window of
/// another program.
///
/// Dropping the task does not close the window, but then nobody hears of the selection.
pub fn pick(wanted: Wanted, cx: &mut App) -> Task<Result<Option<Picture>, PickError>> {
    hide(cx);
    palette_window::hide(cx);
    clipboard_window::hide(cx);
    emoji_window::hide(cx);
    scan_window::hide(cx);
    camera_window::hide(cx);
    let services = Services::global(cx).clone();
    let shell = cx.global_mut::<Shell>();
    shell.selections += 1;
    let id = shell.selections;
    shell.area = Some(Picking {
        id,
        window: None,
        unread: None,
    });
    // One that the user has open is a part of what they see.
    let hide_own_windows = matches!(shell.main, Slot::Closed);
    // Plasma on X11 does not. Where KWin refuses, the wait is before the next way to a picture.
    let is_hidden =
        hide_own_windows && services.media.can_hide_own_windows() && cx.compositor_name() != "X11";
    let request = StillRequest {
        hide_own_windows,
        can_pick_area: true,
    };
    cx.spawn(async move |cx| {
        let wait = if is_hidden { HAND_OVER } else { FADED };
        cx.background_executor().timer(wait).await;
        let picked = select(id, wanted, request, services, cx).await;
        cx.update(|cx| closed(id, cx));
        match picked {
            Err(PickError::Screen(error)) if error.is_declined() => Ok(None),
            picked => picked,
        }
    })
}

/// Closes the window if it is open, and gives up what was asked for.
pub(super) fn hide(cx: &mut App) {
    let Some(picking) = &cx.global::<Shell>().area else {
        return;
    };
    let (id, window) = (picking.id, picking.window);
    closed(id, cx);
    if let Some(window) = window {
        // Fails when the system closed the window first.
        let _ = window.update(cx, |_, window, _| window.remove_window());
    }
}

/// Whether the window is open.
pub(super) fn is_open(shell: &Shell) -> bool {
    (shell.area.as_ref()).is_some_and(|picking| picking.window.is_some())
}

fn is_wanted(id: u64, cx: &App) -> bool {
    (cx.global::<Shell>().area.as_ref()).is_some_and(|picking| picking.id == id)
}

fn closed(id: u64, cx: &mut App) {
    if is_wanted(id, cx)
        && let Some(unread) = (cx.global_mut::<Shell>().area.take()).and_then(|it| it.unread)
    {
        give_back(unread, cx);
    }
}

/// A picture of the screen, ready to be shown.
struct Prepared {
    picture: Picture,
    is_area: bool,
    screen: Option<ScreenPlace>,
    tiles: Vec<Tile>,
}

/// A part of the picture as the graphics card takes it, and where it belongs.
struct Tile(Arc<RenderImage>, Area);

/// Blocks, as the desktop may ask the user something.
fn prepare(services: &Services, request: &StillRequest) -> Result<Prepared, PickError> {
    let still = services.media.still(request, PATIENCE)?;
    if let Some(file) = &still.left_behind {
        services.notify.warning(
            "A picture of your screen was not deleted",
            format!(
                "Your desktop saved it as {}. Delete it if you do not want it.",
                file.display()
            ),
        );
    }
    let picture = Picture::from_frame(&still.frame)?;
    Ok(Prepared {
        tiles: match still.is_area {
            true => Vec::new(),
            false => tiles(picture.frame(), TILE),
        },
        picture,
        is_area: still.is_area,
        screen: still.screen,
    })
}

/// Cuts a BGRA frame into pictures that are at most `side` long and high.
fn tiles(frame: &VideoFrame, side: u32) -> Vec<Tile> {
    let (width, height) = (frame.width(), frame.height());
    let mut tiles = Vec::new();
    for y in (0..height).step_by(side as usize) {
        for x in (0..width).step_by(side as usize) {
            let area = Area {
                x,
                y,
                width: side.min(width - x),
                height: side.min(height - y),
            };
            let (from, to) = (x as usize * 4, (x + area.width) as usize * 4);
            let rows = frame.rows(0).skip(y as usize).take(area.height as usize);
            let mut pixels = Vec::with_capacity((to - from) * area.height as usize);
            for row in rows {
                pixels.extend_from_slice(&row[from..to]);
            }
            let part = image::RgbaImage::from_raw(area.width, area.height, pixels);
            tiles.extend(part.map(|part| {
                let part = RenderImage::new(vec![image::Frame::new(part)]);
                Tile(Arc::new(part), area)
            }));
        }
    }
    tiles
}

async fn select(
    id: u64,
    wanted: Wanted,
    request: StillRequest,
    services: Services,
    cx: &mut AsyncApp,
) -> Result<Option<Picture>, PickError> {
    let is_wanted = |cx: &mut AsyncApp| cx.update(|cx| is_wanted(id, cx));
    if !is_wanted(cx) {
        return Ok(None);
    }
    let (sender, prepared) = flume::bounded(1);
    // Not on GPUI's threads, which others need while the user thinks.
    std::thread::Builder::new()
        .name("still picture".into())
        .spawn(move || {
            // Nobody waits for it any more if the application ends.
            let _ = sender.send(prepare(&services, &request));
        })
        .map_err(|error| PickError::Failed(error.to_string()))?;
    let prepared = prepared.recv_async().await;
    let prepared =
        prepared.map_err(|_| PickError::Failed("the picture was not taken".into()))??;
    if !is_wanted(cx) {
        return Ok(None);
    }
    let picture = prepared.picture.clone();
    if prepared.is_area {
        return Ok(Some(picture));
    }
    let Some(area) = ask(id, wanted, prepared, cx).await? else {
        return Ok(None);
    };
    let part = cx.background_spawn(async move { picture.crop(area) });
    Ok(part.await)
}

/// Shows the picture, and returns what the user has selected.
async fn ask(
    id: u64,
    wanted: Wanted,
    prepared: Prepared,
    cx: &mut AsyncApp,
) -> Result<Option<Area>, PickError> {
    let (sender, selected) = flume::bounded(1);
    let unread = cx.update(|cx| Services::global(cx).typing.popup());
    let screen = prepared.screen.clone();
    let shown = Shown {
        id,
        wanted,
        size: (prepared.picture.width(), prepared.picture.height()),
        tiles: Arc::new(prepared.tiles),
        answer: sender,
    };
    cx.update(|cx| match &mut cx.global_mut::<Shell>().area {
        Some(picking) if picking.id == id => picking.unread = Some(unread),
        _ => {}
    });
    for frame in cx.update(|cx| frames(screen.as_ref(), cx)) {
        let kind = frame.kind.clone();
        let opened = cx.update(|cx| open(shown.clone(), frame, cx)).await;
        let window = match opened {
            Ok(window) => window,
            Err(error) => {
                log::warn!("the selection of an area did not open as {kind:?}: {error:#}");
                continue;
            }
        };
        let is_kept = cx.update(|cx| match &mut cx.global_mut::<Shell>().area {
            Some(picking) if picking.id == id => {
                picking.window = Some(window);
                true
            }
            // Given up while it was opening, or the user was faster than this.
            _ => {
                let _ = window.update(cx, |_, window, _| window.remove_window());
                false
            }
        });
        // The only other sender is in the window, so its end is an answer, too.
        drop(shown);
        return Ok(match is_kept {
            true => selected.recv_async().await.ok(),
            false => selected.try_recv().ok(),
        });
    }
    Err(PickError::Failed(
        "no window could be made to select an area in".into(),
    ))
}

/// A window to try.
struct Frame {
    kind: WindowKind,
    display: Option<DisplayId>,
    bounds: WindowBounds,
}

/// What to try, best first.
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn frames(screen: Option<&ScreenPlace>, cx: &App) -> Vec<Frame> {
    let some_size = size(px(1280.0), px(720.0));
    #[cfg(target_os = "linux")]
    {
        use gpui_kit::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};

        let is_wayland = cx.compositor_name() == "Wayland";
        let desktop = cx.primary_display().map(|display| display.bounds().size);
        let corner = screen.zip(desktop);
        let corner = corner.map(|(screen, desktop)| x11_corner(screen, desktop));
        let normal = Frame {
            kind: WindowKind::Normal,
            display: None,
            // The desktop puts it on the screen where it would be without full screen.
            bounds: WindowBounds::Fullscreen(Bounds::new(corner.unwrap_or_default(), some_size)),
        };
        if !is_wayland {
            return vec![normal];
        }
        let layer = LayerShellOptions {
            namespace: format!("{APP_ID}-area"),
            layer: Layer::Overlay,
            anchor: Anchor::all(),
            // Over panels as well.
            exclusive_zone: Some(px(-1.0)),
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            ..Default::default()
        };
        let layer = Frame {
            kind: WindowKind::LayerShell(layer),
            // Without one the desktop takes the screen that the user is at.
            display: screen.and_then(|screen| screen_window::wayland_display(&screen.name, cx)),
            // No size of its own: anchored to every edge, it gets that of the screen.
            bounds: WindowBounds::Windowed(Bounds::default()),
        };
        vec![layer, normal]
    }
    #[cfg(not(target_os = "linux"))]
    {
        #[cfg(target_os = "macos")]
        let display = screen_window::mac_display(screen.map_or("", |screen| &screen.name), cx);
        #[cfg(not(target_os = "macos"))]
        let at = screen.and_then(|screen| screen.corner).map(|(x, y)| {
            let (x, y) = (f64::from(x), f64::from(y));
            let scale = crate::system::native_window::desktop_scale(x, y);
            (x / scale, y / scale)
        });
        #[cfg(not(target_os = "macos"))]
        let display = screen_window::display_at(at, cx);
        let bounds = display.as_ref().map(|display| display.bounds());
        vec![Frame {
            kind: WindowKind::PopUp,
            display: display.map(|display| display.id()),
            bounds: WindowBounds::Windowed(
                bounds.unwrap_or(Bounds::new(Point::default(), some_size)),
            ),
        }]
    }
}

/// The corner of a screen as GPUI takes it on X11, where all screens have one scale. `desktop` is GPUI's size
/// of all of them together, which tells the scale: without a window it cannot be asked for.
#[cfg(target_os = "linux")]
fn x11_corner(screen: &ScreenPlace, desktop: Size<Pixels>) -> gpui_kit::Point<Pixels> {
    let (x, y) = screen.corner.unwrap_or_default();
    let ratio = |real: u32, ours: Pixels| match f32::from(ours) {
        ours if ours > 0.0 && real > 0 => real as f32 / ours,
        _ => 1.0,
    };
    // GPUI knows the size from the start of the application. A screen that came since makes the desktop
    // larger in one direction, and the other still has the scale.
    let scale = screen.desktop.map_or(1.0, |size| {
        ratio(size.width, desktop.width).min(ratio(size.height, desktop.height))
    });
    point(px(x as f32 / scale), px(y as f32 / scale))
}

fn open(
    shown: Shown,
    frame: Frame,
    cx: &mut App,
) -> Task<gpui_kit::Result<WindowHandle<AreaPicker>>> {
    let options = WindowOptions {
        window_bounds: Some(frame.bounds),
        titlebar: None,
        focus: true,
        show: true,
        kind: frame.kind,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: frame.display,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some(APP_ID.to_owned()),
        window_decorations: Some(WindowDecorations::Client),
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        window.set_window_title("Rizzy Deck area selection");
        cx.new(|cx| AreaPicker::new(shown, window, cx))
    })
}

/// What the window shows, and where the answer goes.
#[derive(Clone)]
struct Shown {
    id: u64,
    wanted: Wanted,
    /// Of the picture, in its pixels.
    size: (u32, u32),
    tiles: Arc<Vec<Tile>>,
    answer: Sender<Area>,
}

/// The picture of the screen, on which an area is dragged.
pub struct AreaPicker {
    shown: Shown,
    /// Where the drag has begun, and where the pointer is.
    drag: Option<[gpui_kit::Point<Pixels>; 2]>,
    focus: FocusHandle,
}

impl AreaPicker {
    fn new(shown: Shown, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        if window.is_window_active() {
            keyboard_changed(shown.id, true, cx);
        }
        // The first change is the window getting the focus.
        cx.observe_window_activation(window, |this, window, cx| {
            let is_active = window.is_window_active();
            keyboard_changed(this.shown.id, is_active, cx);
            if !is_active {
                log::debug!("the selection of an area lost the focus");
                window.remove_window();
            }
        })
        .detach();
        // A change of the theme blurs the background of every window.
        cx.observe_global_in::<Tokens>(window, |_, window, cx| {
            window.set_background_appearance(WindowBackgroundAppearance::Opaque);
            cx.notify();
        })
        .detach();
        // However it closes: by the user, by the desktop, or with its screen.
        cx.on_release(|this, cx| {
            for Tile(picture, _) in this.shown.tiles.iter() {
                // The graphics card has it as well.
                cx.drop_image(picture.clone(), None);
            }
            closed(this.shown.id, cx);
        })
        .detach();
        Self {
            shown,
            drag: None,
            focus,
        }
    }

    /// What is selected now, in pixels of the picture.
    pub fn selected(&self, window: &Window) -> Option<Area> {
        let [from, to] = self.drag?;
        let point = |at: gpui_kit::Point<Pixels>| (f32::from(at.x), f32::from(at.y));
        self.place(window)
            .selected(self.shown.size, point(from), point(to))
    }

    /// Where the picture is in the window.
    fn place(&self, window: &Window) -> Drawn {
        let room = window.viewport_size();
        Drawn::fit(self.shown.size, (room.width.into(), room.height.into()))
    }

    fn accept(&self, area: Area, window: &mut Window) {
        // Fails when nobody waits for it any more.
        let _ = self.shown.answer.try_send(area);
        window.remove_window();
    }

    fn key_pressed(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if WHOLE_SCREEN.pressed(&event.keystroke) {
            let (width, height) = self.shown.size;
            let all = Area {
                x: 0,
                y: 0,
                width,
                height,
            };
            self.accept(all, window);
        } else if CANCEL_AREA.pressed(&event.keystroke) {
            window.remove_window();
        } else {
            return;
        }
        cx.stop_propagation();
    }

    fn moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some([_, to]) = &mut self.drag else {
            return;
        };
        if event.pressed_button == Some(MouseButton::Left) {
            *to = event.position;
        } else {
            // It was let go of where this window did not hear of it.
            self.drag = None;
        }
        cx.notify();
    }

    fn released(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some([_, to]) = &mut self.drag {
            *to = event.position;
        }
        match self.selected(window) {
            Some(area) => self.accept(area, window),
            // Only a click.
            None => {
                self.drag = None;
                cx.notify();
            }
        }
    }

    /// The part of the picture's place that is dragged over.
    fn marked(&self, place: Drawn) -> Option<Bounds<Pixels>> {
        let [from, to] = self.drag?;
        let left = |x: Pixels| x.clamp(px(place.x), px(place.x + place.width));
        let top = |y: Pixels| y.clamp(px(place.y), px(place.y + place.height));
        let corner = |x: Pixels, y: Pixels| point(left(x), top(y));
        Some(Bounds::from_corners(
            corner(from.x.min(to.x), from.y.min(to.y)),
            corner(from.x.max(to.x), from.y.max(to.y)),
        ))
    }
}

/// Says whether what is typed from now on is typed here.
fn keyboard_changed(id: u64, has_keyboard: bool, cx: &App) {
    let picking = cx.global::<Shell>().area.as_ref();
    let picking = picking.filter(|picking| picking.id == id);
    if let Some(unread) = picking.and_then(|picking| picking.unread.as_ref()) {
        match has_keyboard {
            true => unread.has_keyboard(),
            false => unread.lost_keyboard(),
        }
    }
}

fn at(bounds: Bounds<Pixels>) -> Div {
    div()
        .absolute()
        .left(bounds.origin.x)
        .top(bounds.origin.y)
        .w(bounds.size.width)
        .h(bounds.size.height)
}

/// Everything around `inner`, in four parts that do not overlap.
fn around(inner: Bounds<Pixels>, room: Size<Pixels>) -> [Bounds<Pixels>; 4] {
    let part =
        |left, top, right, bottom| Bounds::from_corners(point(left, top), point(right, bottom));
    let zero = px(0.0);
    let (left, top, right, bottom) = (inner.left(), inner.top(), inner.right(), inner.bottom());
    [
        part(zero, zero, room.width, top),
        part(zero, bottom, room.width, room.height),
        part(zero, top, left, bottom),
        part(right, top, room.width, bottom),
    ]
}

impl Render for AreaPicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The window has no root of the Kit, which would do these.
        let theme = cx.theme();
        let (font, rem) = (theme.font_family.clone(), theme.font_size);
        window.set_rem_size(rem);
        let tokens = cx.tokens();
        let room = window.viewport_size();
        let place = self.place(window);
        let across = place.width / self.shown.size.0 as f32;
        let down = place.height / self.shown.size.1 as f32;
        let pictures = self.shown.tiles.iter().map(|Tile(picture, area)| {
            let corner = point(
                px(place.x + area.x as f32 * across),
                px(place.y + area.y as f32 * down),
            );
            let size = size(
                px(area.width as f32 * across),
                px(area.height as f32 * down),
            );
            at(Bounds::new(corner, size)).child(
                img(ImageSource::Render(picture.clone()))
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        let marked = self.marked(place);
        let dimmed = match marked {
            Some(marked) => around(marked, room).to_vec(),
            None => vec![Bounds::new(Point::default(), room)],
        };
        let scrim = tokens.scrim;
        div()
            .id("area-picker")
            .role(Role::Group)
            .aria_label("Select an area of the screen")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(tokens.panel)
            .font_family(font)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .cursor_crosshair()
            .children(pictures)
            .children(dimmed.into_iter().map(|part| at(part).bg(scrim)))
            .when_some(marked, |this, marked| {
                let line = at(marked.dilate(px(LINE)));
                this.child(line.border(px(LINE)).border_color(cx.tokens().accent))
                    .children(self.label(marked, room, window, cx))
            })
            .when(marked.is_none(), |this| this.child(self.hint(cx)))
            .on_key_down(cx.listener(Self::key_pressed))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.drag = Some([event.position; 2]);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, _, window, _| window.remove_window()),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| this.moved(event, cx)))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::released))
    }
}

impl AreaPicker {
    /// How large the selection is, below its right corner, or in it where there is no room below.
    fn label(
        &self,
        marked: Bounds<Pixels>,
        room: Size<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Option<impl IntoElement> {
        let area = self.selected(window)?;
        let tokens = cx.tokens();
        let length = |length: f32| u(length).to_pixels(window.rem_size());
        let (gap, height) = (length(LABEL_GAP), length(LABEL_HEIGHT));
        let below = marked.bottom() + gap;
        let top = match below + height <= room.height {
            true => below,
            false => marked.bottom() - gap - height,
        };
        let label = div()
            .id("area-size")
            .test_support()
            .flex()
            .flex_none()
            .items_center()
            .h(height)
            .px(u(8.0))
            .rounded(px(radius::SMALL))
            .bg(tokens.panel)
            .border_1()
            .border_color(tokens.outline)
            .text_size(u(text::SMALL))
            .whitespace_nowrap()
            .child(format!("{} \u{d7} {}", area.width, area.height));
        // Ends where the selection does, unless that is too close to the left edge.
        let end = marked.right().max(length(110.0)).min(room.width);
        Some(
            div()
                .absolute()
                .top(top)
                .left_0()
                .w(end)
                .flex()
                .justify_end()
                .child(label),
        )
    }

    /// What to do. It is not there while something is dragged, as it may be in the way.
    fn hint(&self, cx: &App) -> impl IntoElement {
        let tokens = cx.tokens();
        let key = |key: &BuiltinKey, title: &'static str| {
            // Neither is said while a shortcut of the user has the key.
            key.shown(cx).map(|keys| {
                div()
                    .flex()
                    .items_center()
                    .gap(u(6.0))
                    .child(Keycaps::parse(keys).at(Where::AreaPicker))
                    .child(title)
            })
        };
        let hint = div()
            .id("area-hint")
            .test_support()
            .flex()
            .items_center()
            .gap(u(16.0))
            .px(u(14.0))
            .py(u(9.0))
            .rounded(px(radius::PANEL))
            .bg(tokens.panel)
            .border_1()
            .border_color(tokens.outline)
            .text_color(tokens.text_secondary)
            .child(
                div()
                    .text_color(tokens.text)
                    .child(self.shown.wanted.hint()),
            )
            .children(key(&WHOLE_SCREEN, "for the whole screen"))
            .children(key(&CANCEL_AREA, "to cancel"));
        div()
            .absolute()
            .bottom(u(48.0))
            .left_0()
            .w_full()
            .flex()
            .justify_center()
            .child(hint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_core::media::PixelFormat;

    #[cfg(target_os = "linux")]
    #[test]
    fn the_window_opens_on_the_screen_of_the_picture_on_x11() {
        let at = |corner, (width, height)| ScreenPlace {
            corner,
            desktop: Some(deck_capture::Size::new(width, height)),
            ..ScreenPlace::named("DP-2")
        };
        // Three screens of 1920x1080 beside each other, at the scale 2.
        let scaled = size(px(2880.0), px(540.0));
        let middle = Some((1920, 0));
        for (screen, desktop, expected) in [
            (at(middle, (5760, 1080)), scaled, (960.0, 0.0)),
            // The third one came later.
            (
                at(middle, (5760, 1080)),
                size(px(1920.0), px(540.0)),
                (960.0, 0.0),
            ),
            (
                at(middle, (5760, 1080)),
                size(px(5760.0), px(1080.0)),
                (1920.0, 0.0),
            ),
            (at(None, (5760, 1080)), scaled, (0.0, 0.0)),
            (at(middle, (5760, 1080)), Size::default(), (1920.0, 0.0)),
            (ScreenPlace::named("DP-2"), scaled, (0.0, 0.0)),
        ] {
            let expected = point(px(expected.0), px(expected.1));
            assert_eq!(x11_corner(&screen, desktop), expected, "{screen:?}");
        }
    }

    #[test]
    fn a_picture_is_cut_where_the_graphics_card_wants_it() {
        // The blue of each pixel is its number.
        let data = (0..15_u8)
            .flat_map(|number| [number, 0, 0, 255])
            .collect::<Vec<_>>();
        let frame = VideoFrame::packed(5, 3, PixelFormat::Bgra8, data, Duration::ZERO).unwrap();
        let tiles = tiles(&frame, 2);
        assert_eq!(tiles.len(), 6);
        let Tile(picture, area) = &tiles[5];
        let expected = Area {
            x: 4,
            y: 2,
            width: 1,
            height: 1,
        };
        assert_eq!(
            (*area, picture.as_bytes(0)),
            (expected, Some(&[14, 0, 0, 255][..]))
        );
        let Tile(picture, area) = &tiles[1];
        assert_eq!((area.x, area.width, area.height), (2, 2, 2));
        let blue = picture.as_bytes(0).unwrap().iter().step_by(4).copied();
        assert_eq!(blue.collect::<Vec<_>>(), [2, 3, 7, 8]);
    }

    #[test]
    fn what_is_dimmed_and_the_selection_fill_the_window_once() {
        let area =
            |bounds: &Bounds<Pixels>| f32::from(bounds.size.width) * f32::from(bounds.size.height);
        let room = size(px(100.0), px(80.0));
        let inner = Bounds::from_corners(point(px(10.0), px(20.0)), point(px(60.0), px(80.0)));
        let parts = around(inner, room);
        let whole: f32 = parts.iter().map(area).sum::<f32>() + area(&inner);
        assert_eq!(whole, 8000.0);
        assert!(
            parts
                .iter()
                .all(|part| !part.intersects(&inner) || area(part) == 0.0)
        );
    }
}
