//! The canvas of the active scene: a live picture on which items are selected, moved, resized and
//! cropped.

use super::geometry::{Guides, Handle, Rect, SnapLines, cropped, fitted, moved, resized};
use super::sharing::Offer;
use super::text::{item_name, source_icon};
use super::widgets::{Titled as _, list_focus};
use crate::bridge;
use crate::theme::{ActiveTokens as _, radius, text, u};
use crate::ui::{EntryMenu as _, icon};
use deck_core::flume::Receiver;
use deck_core::media::{PixelFormat, VideoFrame};
use deck_recorder::{
    CanvasSize, FrameRate, ItemId, PreviewOptions, RecorderHandle, Scene, SceneItem,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The room around the canvas in its area, in which the handles of an item at its edge can still be
/// reached.
pub const MARGIN: f32 = 12.0;
/// How far beside the canvas the marks of the selected item may be, in design pixels. Those of an item
/// that is larger are at this edge, where they can be seen and reached.
const EDGE: f32 = 6.0;
/// How near the pointer has to be to a handle, or an edge to a line, in design pixels.
const REACH: f32 = 8.0;
/// While something is dragged, the recorder hears of it this often. It saves the scene every time.
const PACE: Duration = Duration::from_millis(40);
const PREVIEW_FPS: u32 = 30;

/// What the user did on the canvas.
pub enum StageEvent {
    Select(Option<ItemId>),
    /// The item is now like this. Sent while it is dragged, too.
    Edit(Box<SceneItem>),
    Remove(ItemId),
    /// Wants to pick what this item shows.
    Choose(ItemId),
    /// Pressed the button of a [`Message`].
    Act,
}

/// What stands on the canvas while there is no picture, or while the picture is empty.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub icon: &'static str,
    pub title: SharedString,
    pub text: SharedString,
    pub action: Option<SharedString>,
    /// The action for a screen reader, if it needs more words.
    pub label: Option<SharedString>,
    /// The action is under way.
    pub is_waiting: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    Move,
    Resize(Handle),
    Crop(Handle),
}

struct Gesture {
    drag: Drag,
    /// The item as it was when the button went down.
    start: SceneItem,
    /// Where that was, on the canvas.
    pressed: (f32, f32),
    /// Where the drag is counted from. That is the real place of a handle that is drawn elsewhere, so
    /// that its edge comes to the pointer.
    from: (f32, f32),
    lines: SnapLines,
    guides: Guides,
    sent: Instant,
    has_moved: bool,
}

struct Preview {
    width: u32,
    _frames: Task<()>,
}

/// The view of the canvas.
pub struct Stage {
    scene: Option<Scene>,
    selected: Option<ItemId>,
    /// The size of the selected item's source, if it is known.
    source_size: Option<(u32, u32)>,
    message: Option<Message>,
    /// The items that show nothing until the user has picked or shared something.
    unchosen: Vec<(ItemId, Offer)>,
    /// Handles crop instead of resizing.
    pub cropping: bool,
    /// Where the canvas was drawn last.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    gesture: Option<Gesture>,
    preview: Option<Preview>,
    recorder: Option<RecorderHandle>,
    picture: Option<Arc<RenderImage>>,
    /// Pictures that were shown. The window keeps them in memory until it is told.
    old: Vec<Arc<RenderImage>>,
    frames: u64,
    focus: FocusHandle,
    /// Adds what can be done with an item to a menu.
    item_menu: ItemMenu,
}

type ItemMenu = Rc<dyn Fn(PopupMenu, &ItemId, &App) -> PopupMenu>;

impl EventEmitter<StageEvent> for Stage {}

impl Stage {
    /// An empty canvas. `item_menu` adds what can be done with an item to a menu.
    pub fn new(
        item_menu: impl Fn(PopupMenu, &ItemId, &App) -> PopupMenu + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            item_menu: Rc::new(item_menu),
            scene: None,
            selected: None,
            source_size: None,
            message: None,
            unchosen: Vec::new(),
            cropping: false,
            bounds: Rc::default(),
            gesture: None,
            preview: None,
            recorder: None,
            picture: None,
            old: Vec::new(),
            frames: 0,
            focus: list_focus(cx),
        }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// How many pictures were shown.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn has_preview(&self) -> bool {
        self.preview.is_some()
    }

    /// Shows this scene. While an item is dragged, its place on the canvas stays as it is.
    pub fn set_scene(&mut self, scene: Option<Scene>, selected: Option<ItemId>) {
        let same = match (&self.scene, &scene) {
            (Some(old), Some(new)) => old.id == new.id,
            _ => false,
        };
        if !same || self.selected != selected {
            self.gesture = None;
        }
        let dragged = self.gesture.as_ref().and(self.selected_item()).cloned();
        self.scene = scene;
        self.selected = selected;
        if let Some(dragged) = dragged {
            self.put(dragged);
        }
    }

    pub fn set_source_size(&mut self, size: Option<(u32, u32)>) {
        self.source_size = size;
    }

    pub fn set_message(&mut self, message: Option<Message>) {
        self.message = message;
    }

    pub fn set_unchosen(&mut self, items: Vec<(ItemId, Offer)>) {
        self.unchosen = items;
    }

    /// Starts the live picture, or ends it with `None`.
    pub fn set_recorder(&mut self, recorder: Option<RecorderHandle>, cx: &mut Context<Self>) {
        if recorder.is_none() {
            self.preview = None;
            self.old.extend(self.picture.take());
        }
        self.recorder = recorder;
        cx.notify();
    }

    /// Asks for pictures as large as they are shown, in a few steps.
    fn follow_size(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(recorder) = &self.recorder else {
            return;
        };
        // As of the frame before; the first picture brings the next frame.
        let shown = f32::from(self.bounds.get().size.width) * window.scale_factor();
        let width = [640, 960, 1280]
            .into_iter()
            .find(|width| *width as f32 >= shown * 0.95)
            .unwrap_or(1920);
        if self.preview.as_ref().is_some_and(|now| now.width == width) {
            return;
        }
        let frames: Receiver<VideoFrame> = recorder.frames(PreviewOptions {
            max_size: Some(CanvasSize::new(width, width)),
            max_fps: Some(FrameRate::whole(PREVIEW_FPS)),
        });
        self.preview = Some(Preview {
            width,
            _frames: bridge::deliver(frames, cx, |this: &mut Self, frames, cx| {
                if let Some(picture) = frames.last().and_then(to_picture) {
                    this.old.extend(this.picture.replace(picture));
                    this.frames += 1;
                    cx.notify();
                }
            }),
        });
    }

    fn selected_item(&self) -> Option<&SceneItem> {
        let id = self.selected.as_ref()?;
        let mut items = self.scene.as_ref()?.items.iter();
        items.find(|item| item.id == *id)
    }

    fn put(&mut self, item: SceneItem) {
        if let Some(scene) = &mut self.scene
            && let Some(old) = scene.items.iter_mut().find(|old| old.id == item.id)
        {
            *old = item;
        }
    }

    fn canvas(&self) -> (f32, f32) {
        self.scene.as_ref().map_or((1920.0, 1080.0), |scene| {
            (scene.canvas.width as f32, scene.canvas.height as f32)
        })
    }

    /// Canvas pixels in one pixel of the window.
    fn scale(&self) -> f32 {
        let width = f32::from(self.bounds.get().size.width);
        if width > 0.0 {
            self.canvas().0 / width
        } else {
            1.0
        }
    }

    fn to_canvas(&self, at: Point<Pixels>) -> (f32, f32) {
        let from = at - self.bounds.get().origin;
        let scale = self.scale();
        (f32::from(from.x) * scale, f32::from(from.y) * scale)
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.to_canvas(event.position);
        let reach = f32::from(crate::theme::to_px(u(REACH), window)) * self.scale();
        self.focus.focus(window, cx);
        let on_handle = self
            .selected_item()
            .filter(|item| !item.locked)
            .and_then(|item| {
                let rect = Rect::of(item);
                let shown = self.shown(rect, window);
                let handle = Handle::ALL.into_iter().find(|handle| {
                    let (x, y) = handle.on(shown);
                    (x - at.0).abs() <= reach && (y - at.1).abs() <= reach
                })?;
                let ((x, y), drawn) = (handle.on(rect), handle.on(shown));
                let from = (
                    if x == drawn.0 { at.0 } else { x },
                    if y == drawn.1 { at.1 } else { y },
                );
                Some((handle, from))
            });
        if let Some((handle, from)) = on_handle {
            let crop = self.cropping || event.modifiers.alt;
            let drag = if crop {
                Drag::Crop(handle)
            } else {
                Drag::Resize(handle)
            };
            self.begin(drag, at, from);
            cx.notify();
            return;
        }
        let hit = self.hit(at);
        // A click without a drag goes to what is on top.
        if hit != self.selected {
            self.selected.clone_from(&hit);
            self.source_size = None;
            cx.emit(StageEvent::Select(hit.clone()));
        }
        if hit.is_some() {
            self.begin(Drag::Move, at, at);
        }
        cx.notify();
    }

    /// The item at a place of the canvas.
    fn hit(&self, at: (f32, f32)) -> Option<ItemId> {
        let scene = self.scene.as_ref()?;
        let mut from_top = scene.items.iter().rev();
        // The selected item keeps the pointer if it is under it, also below others.
        let selected = self.selected_item();
        selected
            .filter(|item| can_be_hit(item, at))
            .or_else(|| from_top.find(|item| can_be_hit(item, at)))
            .map(|item| item.id.clone())
    }

    /// Selects the item below the pointer, whose menu opens then. Beside the items there is none.
    fn right_click(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.hit(self.to_canvas(window.mouse_position())) else {
            cx.stop_propagation();
            return;
        };
        self.focus.focus(window, cx);
        if self.selected.as_ref() != Some(&hit) {
            self.selected = Some(hit.clone());
            self.source_size = None;
            cx.emit(StageEvent::Select(Some(hit)));
        }
        cx.notify();
    }

    /// The part of a box whose marks are drawn: all of it, unless it goes far over the canvas.
    fn shown(&self, rect: Rect, window: &Window) -> Rect {
        let edge = f32::from(crate::theme::to_px(u(EDGE), window)) * self.scale();
        let (width, height) = self.canvas();
        rect.within(Rect::new(
            -edge,
            -edge,
            width + 2.0 * edge,
            height + 2.0 * edge,
        ))
    }

    fn begin(&mut self, drag: Drag, pressed: (f32, f32), from: (f32, f32)) {
        let (Some(start), Some(scene)) = (self.selected_item().cloned(), &self.scene) else {
            return;
        };
        let others = scene
            .items
            .iter()
            .filter(|item| item.visible && item.id != start.id)
            .map(Rect::of);
        self.gesture = Some(Gesture {
            drag,
            lines: SnapLines::new(self.canvas(), others),
            start,
            pressed,
            from,
            guides: Guides::default(),
            sent: Instant::now(),
            has_moved: false,
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &Window, cx: &mut Context<Self>) {
        if self.gesture.is_none() {
            return;
        }
        // The button went up where nobody saw it, such as outside of the window.
        if event.pressed_button != Some(MouseButton::Left) {
            self.mouse_up(cx);
            return;
        }
        let at = self.to_canvas(event.position);
        let reach = f32::from(crate::theme::to_px(u(REACH), window)) * self.scale();
        let source = self
            .source_size
            .map(|(width, height)| (width as f32, height as f32));
        let Some(gesture) = &mut self.gesture else {
            return;
        };
        let by = (at.0 - gesture.from.0, at.1 - gesture.from.1);
        // A hand that shakes while clicking moves nothing.
        let moved_by = (at.0 - gesture.pressed.0, at.1 - gesture.pressed.1);
        if !gesture.has_moved && moved_by.0.abs().max(moved_by.1.abs()) < reach * 0.4 {
            return;
        }
        gesture.has_moved = true;
        let reach = if event.modifiers.secondary(cx) {
            0.0
        } else {
            reach
        };
        let start = Rect::of(&gesture.start);
        let mut item = gesture.start.clone();
        let (rect, guides) = match gesture.drag {
            Drag::Move => moved(start, by, &gesture.lines, reach),
            Drag::Resize(handle) => {
                let keep_shape = !event.modifiers.shift;
                resized(start, handle, by, keep_shape, &gesture.lines, reach)
            }
            Drag::Crop(handle) => {
                item = cropped(&gesture.start, handle, by, source);
                (Rect::of(&item), Guides::default())
            }
        };
        rect.write_to(&mut item);
        gesture.guides = guides;
        let is_due = gesture.sent.elapsed() >= PACE;
        if is_due {
            gesture.sent = Instant::now();
        }
        self.put(item.clone());
        if is_due {
            cx.emit(StageEvent::Edit(Box::new(item)));
        }
        cx.notify();
    }

    fn mouse_up(&mut self, cx: &mut Context<Self>) {
        let Some(gesture) = self.gesture.take() else {
            return;
        };
        if gesture.has_moved {
            if let Some(item) = self.selected_item().cloned() {
                cx.emit(StageEvent::Edit(Box::new(item)));
            }
        } else if let Some(scene) = &self.scene
            && gesture.drag == Drag::Move
        {
            let mut from_top = scene.items.iter().rev();
            let top = from_top.find(|item| can_be_hit(item, gesture.pressed));
            let top = top.map(|item| item.id.clone());
            if top != self.selected {
                self.selected.clone_from(&top);
                self.source_size = None;
                cx.emit(StageEvent::Select(top));
            }
        }
        cx.notify();
    }

    /// Gives up what is being dragged.
    fn cancel(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(gesture) = self.gesture.take() else {
            return false;
        };
        self.put(gesture.start.clone());
        cx.emit(StageEvent::Edit(Box::new(gesture.start)));
        cx.notify();
        true
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let modifiers = keys.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt {
            return;
        }
        let step = if modifiers.shift { 10.0 } else { 1.0 };
        let by = match keys.key.as_str() {
            "left" => (-step, 0.0),
            "right" => (step, 0.0),
            "up" => (0.0, -step),
            "down" => (0.0, step),
            "escape" => {
                if !self.cancel(cx) {
                    if self.selected.is_none() {
                        return;
                    }
                    self.selected = None;
                    cx.emit(StageEvent::Select(None));
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            "delete" | "backspace" => {
                if let Some(item) = self.selected_item().filter(|item| !item.locked) {
                    let id = item.id.clone();
                    cx.emit(StageEvent::Remove(id));
                    cx.stop_propagation();
                }
                return;
            }
            _ => return,
        };
        let Some(item) = self.selected_item().filter(|item| !item.locked) else {
            return;
        };
        let mut item = item.clone();
        item.position.x += by.0;
        item.position.y += by.1;
        self.put(item.clone());
        cx.emit(StageEvent::Edit(Box::new(item)));
        cx.stop_propagation();
        cx.notify();
    }

    /// The outline of the selected item with its handles, and the lines it has snapped to.
    fn render_selection(&self, window: &Window, cx: &App) -> Vec<AnyElement> {
        let tokens = cx.tokens();
        let canvas = self.canvas();
        let guides = self.gesture.as_ref().map(|gesture| gesture.guides);
        let guides = guides.unwrap_or_default();
        let mut parts: Vec<AnyElement> = Vec::new();
        // Two lines side by side, one of which can be seen on any picture.
        let pair = [(0.0, tokens.accent), (1.0, tokens.on_accent)];
        if let Some(x) = guides.x {
            parts.extend(pair.map(|(beside, color)| {
                let line = div().absolute().top_0().h_full().w(px(1.0)).bg(color);
                let line = line.left(relative(x / canvas.0)).ml(px(beside));
                line.into_any_element()
            }));
        }
        if let Some(y) = guides.y {
            parts.extend(pair.map(|(beside, color)| {
                let line = div().absolute().left_0().w_full().h(px(1.0)).bg(color);
                let line = line.top(relative(y / canvas.1)).mt(px(beside));
                line.into_any_element()
            }));
        }
        let Some(item) = self.selected_item() else {
            return parts;
        };
        let whole = Rect::of(item);
        let rect = self.shown(whole, window);
        let color = if item.locked {
            tokens.text_secondary
        } else {
            tokens.accent
        };
        let end = |start: f32, length: f32| start + length;
        // The sides at which it goes on, which are not its real ones.
        let goes_on = [
            rect.x > whole.x,
            rect.y > whole.y,
            end(rect.x, rect.width) < end(whole.x, whole.width),
            end(rect.y, rect.height) < end(whole.y, whole.height),
        ];
        let lines = goes_on.into_iter().enumerate().map(|(side, goes_on)| {
            // Whatever is behind the line, one of the two can be seen.
            let pair = [
                (px(-1.0), tokens.on_accent, false),
                (px(0.0), color, goes_on),
            ];
            pair.map(|(at, color, is_dashed)| {
                let line = div().absolute().border_color(color);
                let line = match side {
                    0 => line.left(at).top(at).bottom(at).border_l_1(),
                    1 => line.top(at).left(at).right(at).border_t_1(),
                    2 => line.right(at).top(at).bottom(at).border_r_1(),
                    _ => line.bottom(at).left(at).right(at).border_b_1(),
                };
                line.when(is_dashed || self.cropping, |this| this.border_dashed())
            })
        });
        parts.push(
            div()
                .id("stage-selection")
                .aria_label(item_name(item))
                .test_support()
                .absolute()
                .left(relative(rect.x / canvas.0))
                .top(relative(rect.y / canvas.1))
                .w(relative(rect.width / canvas.0))
                .h(relative(rect.height / canvas.1))
                .children(lines.flatten())
                .into_any_element(),
        );
        if item.locked {
            return parts;
        }
        for handle in Handle::ALL {
            let (x, y) = handle.on(rect);
            let cursor = match (handle.x, handle.y) {
                (0, _) => CursorStyle::ResizeUpDown,
                (_, 0) => CursorStyle::ResizeLeftRight,
                (x, y) if x == y => CursorStyle::ResizeUpLeftDownRight,
                _ => CursorStyle::ResizeUpRightDownLeft,
            };
            parts.push(
                div()
                    .id(SharedString::from(format!("handle-{}", handle.name())))
                    .test_support()
                    .absolute()
                    .left(relative(x / canvas.0))
                    .top(relative(y / canvas.1))
                    .ml(px(-4.0))
                    .mt(px(-4.0))
                    .size(px(8.0))
                    .rounded(px(if self.cropping { 0.0 } else { 2.0 }))
                    .bg(color)
                    .border_1()
                    .border_color(tokens.on_accent)
                    .cursor(cursor)
                    .into_any_element(),
            );
        }
        parts
    }
}

/// The least width for a button that says what is chosen with it.
const WHOLE_LABEL: f32 = 176.0;

/// The places of items that have nothing to show yet, with a button to choose it.
fn render_unchosen(stage: &Stage, window: &Window, cx: &Context<Stage>) -> Vec<AnyElement> {
    let tokens = cx.tokens();
    let canvas = stage.canvas();
    // As of the frame before; nothing but the first frame is without one.
    let width = stage.bounds.get().size.width / crate::theme::to_px(u(1.0), window);
    let items = stage.scene.iter().flat_map(|scene| &scene.items);
    items
        .filter(|item| item.visible)
        .filter_map(|item| {
            let mut offers = stage.unchosen.iter();
            Some((item, &offers.find(|(id, _)| *id == item.id)?.1))
        })
        .map(|(item, offer)| {
            let rect = Rect::of(item);
            let id = item.id.clone();
            let name = SharedString::from(item_name(item));
            let tip = match offer.is_not_shared() {
                true => format!("\u{201c}{name}\u{201d} is not shared. {}", offer.reason),
                false => format!("{} \u{201c}{name}\u{201d} shows nothing yet", offer.button),
            };
            let has_room = rect.width / canvas.0 * width >= WHOLE_LABEL;
            div()
                .absolute()
                .left(relative(rect.x / canvas.0))
                .top(relative(rect.y / canvas.1))
                .w(relative(rect.width / canvas.0))
                .h(relative(rect.height / canvas.1))
                .flex()
                .items_center()
                .justify_center()
                .border_1()
                .border_dashed()
                .border_color(tokens.text_secondary)
                .bg(tokens.window.opacity(0.4))
                .child(
                    Button::new(SharedString::from(format!("choose-{id}")))
                        .outline()
                        .small()
                        .icon(icon(source_icon(&item.source), 14.0, tokens.text_secondary))
                        .title(match has_room {
                            true => offer.button.clone(),
                            false => offer.short.into(),
                        })
                        .accessibility_label(offer.label.clone())
                        .disabled(offer.is_waiting)
                        .bg(tokens.panel)
                        .tooltip(tip)
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(StageEvent::Choose(id.clone()));
                        })),
                )
                .into_any_element()
        })
        .collect()
}

fn can_be_hit(item: &SceneItem, at: (f32, f32)) -> bool {
    item.visible && !item.locked && Rect::of(item).contains(at.0, at.1)
}

/// A frame as GPUI draws it.
fn to_picture(frame: &VideoFrame) -> Option<Arc<RenderImage>> {
    let converted;
    let frame = if frame.format() == PixelFormat::Bgra8 {
        frame
    } else {
        converted = frame.convert_to(PixelFormat::Bgra8).ok()?;
        &converted
    };
    let (width, height) = (frame.width(), frame.height());
    let mut pixels = Vec::with_capacity(width as usize * height as usize * 4);
    for row in frame.rows(0) {
        pixels.extend_from_slice(row);
    }
    let picture = image::RgbaImage::from_raw(width, height, pixels)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(picture)])))
}

impl Render for Stage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        for old in self.old.drain(..) {
            if let Err(error) = window.drop_image(old) {
                log::warn!("a preview picture stays in memory: {error}");
            }
        }
        self.follow_size(window, cx);
        let tokens = cx.tokens();
        let bounds = self.bounds.clone();
        let stage = cx.entity();
        let name = self.scene.as_ref().map(|scene| scene.name.clone());
        let wants_picture = self.recorder.is_some() && self.picture.is_none();
        let message = self.message.clone().or_else(|| {
            wants_picture.then(|| Message {
                icon: "video",
                title: "Starting the preview\u{2026}".into(),
                text: SharedString::default(),
                action: None,
                label: None,
                is_waiting: false,
            })
        });
        let unchosen = render_unchosen(self, window, cx);
        let selection = self.render_selection(window, cx);
        let picture = self.picture.clone();
        let (focus, shape) = (self.focus.clone(), self.canvas());
        let (raised, weak) = (tokens.raised, cx.weak_entity());
        let picture = move |height: f32, cx: &App| {
            div()
                .id("canvas")
                .test_support()
                .relative()
                .child(
                    div()
                        .size_full()
                        .rounded(px(radius::CONTROL))
                        .overflow_hidden()
                        .bg(raised)
                        .when_some(picture.clone(), |this, picture| {
                            this.child(img(picture).size_full().object_fit(ObjectFit::Fill))
                        }),
                )
                .when_some(message, |this, message| {
                    this.child(render_message(message, height, picture.is_some(), weak, cx))
                })
                .children(unchosen)
                .children(selection)
                // A drag goes on when the pointer leaves the canvas.
                .child(
                    canvas(
                        move |area, _, _| bounds.set(area),
                        move |_, (), window, _| {
                            // Also without a drag: one may begin and end before the next
                            // picture is drawn.
                            let on_move = stage.clone();
                            window.on_mouse_event(
                                move |event: &MouseMoveEvent, phase, window, cx| {
                                    if phase == DispatchPhase::Capture
                                        && on_move.read(cx).gesture.is_some()
                                    {
                                        on_move.update(cx, |stage, cx| {
                                            stage.mouse_move(event, window, cx);
                                        });
                                    }
                                },
                            );
                            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Capture
                                    && event.button == MouseButton::Left
                                {
                                    stage.update(cx, |stage, cx| stage.mouse_up(cx));
                                }
                            });
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
        };
        div()
            .id("stage")
            .role(Role::Group)
            .aria_label(format!("Canvas of {}", name.unwrap_or_default()))
            .test_support()
            .track_focus(&focus)
            .size_full()
            .rounded(px(radius::PANEL))
            .border_1()
            .border_color(tokens.accent.opacity(0.0))
            .focus_visible(|style| style.border_color(tokens.accent))
            .overflow_hidden()
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.mouse_down(event, window, cx)),
            )
            .child(Fitted {
                shape,
                inside: None,
                picture: Some(picture),
            })
            .entry_menu_of(
                cx.weak_entity(),
                None,
                Self::right_click,
                |stage, menu, _, cx| {
                    let stage = stage.read(cx);
                    match &stage.selected {
                        Some(id) => (stage.item_menu)(menu, id, cx),
                        None => menu,
                    }
                },
            )
    }
}

/// Draws a picture as large as its shape can be in the area this gets, in the middle of it. The size is
/// computed once the area is known, so the picture is right in the first frame of every size.
struct Fitted<F> {
    shape: (f32, f32),
    /// Makes it, for its height in design pixels.
    picture: Option<F>,
    /// The same with its size.
    inside: Option<AnyElement>,
}

impl<F, E> Element for Fitted<F>
where
    F: FnOnce(f32, &App) -> E + 'static,
    E: IntoElement + Styled + 'static,
{
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = relative(1.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(picture) = self.picture.take() else {
            return;
        };
        let area = (f32::from(bounds.size.width), f32::from(bounds.size.height));
        let margin = f32::from(crate::theme::to_px(u(MARGIN), window));
        let place = fitted(area, self.shape, margin);
        let (width, height) = (px(place.width), px(place.height));
        let unit = f32::from(crate::theme::to_px(u(1.0), window));
        let picture = picture(place.height / unit, cx);
        let mut inside = picture.w(width).h(height).into_any_element();
        let room = size(
            AvailableSpace::Definite(width),
            AvailableSpace::Definite(height),
        );
        inside.layout_as_root(room, window, cx);
        let at = bounds.origin + point(px(place.x), px(place.y));
        inside.prepaint_at(at, window, cx);
        self.inside = Some(inside);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(inside) = &mut self.inside {
            inside.paint(window, cx);
        }
    }
}

/// On a canvas lower than this, in design pixels, a message has only its title and its button.
const LOW_MESSAGE: f32 = 176.0;

fn render_message(
    message: Message,
    height: f32,
    has_picture: bool,
    stage: WeakEntity<Stage>,
    cx: &App,
) -> impl IntoElement + use<> {
    let tokens = cx.tokens();
    let is_low = height < LOW_MESSAGE;
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id("stage-message")
                .role(Role::Status)
                .aria_label(message.title.clone())
                .test_support()
                .max_w(relative(if is_low { 0.94 } else { 0.9 }))
                .flex()
                .items_center()
                .map(|this| match is_low {
                    // One below the other where the canvas is narrow, too.
                    true => this
                        .flex_wrap()
                        .justify_center()
                        .gap_x(u(12.0))
                        .gap_y(u(4.0))
                        .p(u(4.0)),
                    false => this.flex_col().gap(u(4.0)).p(u(12.0)),
                })
                .rounded(px(radius::CONTROL))
                // On a picture of any color it needs a ground of its own.
                .when(has_picture, |this| this.bg(tokens.panel))
                .text_center()
                .text_size(u(text::BODY))
                .line_height(u(20.0))
                .when(!is_low, |this| {
                    this.child(icon(message.icon, 20.0, tokens.text_tertiary))
                })
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(tokens.text)
                        .when(is_low, |this| this.min_w_0().text_size(u(text::SMALL)))
                        .child(message.title),
                )
                .when(!is_low && !message.text.is_empty(), |this| {
                    this.child(
                        div()
                            .max_w(u(320.0))
                            .text_size(u(text::SMALL))
                            .line_height(u(16.0))
                            .text_color(tokens.text_secondary)
                            .child(message.text),
                    )
                })
                .when_some(message.action, |this, action| {
                    this.child(
                        div().when(!is_low, |this| this.pt(u(8.0))).child(
                            Button::new("stage-action")
                                .primary()
                                .small()
                                .title(action)
                                .disabled(message.is_waiting)
                                .when_some(message.label, |this, label| {
                                    this.accessibility_label(label)
                                })
                                .on_click(move |_, _, cx| {
                                    // Fails when the window is closing.
                                    let _ = stage.update(cx, |_, cx| cx.emit(StageEvent::Act));
                                }),
                        ),
                    )
                }),
        )
}
