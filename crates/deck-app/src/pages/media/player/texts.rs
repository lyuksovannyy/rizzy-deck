//! The texts on the videos of a recording: adding and changing them, and moving them on the stage.
//!
//! A text belongs to one video, and is drawn on it by the player as it is by whoever saves. What is drawn here is only
//! what surrounds it while it is edited. How large it is says the player with every picture ([`TextBox`]), so that no
//! letter is measured on the main thread. Its place is counted in pixels of its video, and moving it is that of the
//! sources in the scene editor ([`geometry`](crate::pages::recorder::geometry)).

use super::super::timeline::{Bar, BarMenu};
use super::RecordingPlayer;
use super::actions::{Act, Entry, Offer};
use super::effects::Tab;
use super::keys::{Press, key_of};
use super::stage::{HANDLE, SHAKE};
use super::text_panel::Fields;
use crate::pages::recorder::geometry::{Guides, Handle, Rect, SnapLines, moved, resized};
use crate::theme::{ActiveTokens as _, u};
use crate::ui::EntryMenu as _;
use deck_recorder::CanvasSize;
use deck_recorder::takes::{
    EditedVideo, MIN_LENGTH, PictureInfo, SNAP_REACH, Seek, StageRect, TextBox, TextLayer,
};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::ShowContextMenu;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

/// The handles of a text: the corners change its letters, and the sides where its lines wrap.
const HANDLES: [Handle; 6] = [
    Handle { x: -1, y: -1 },
    Handle { x: 1, y: -1 },
    Handle { x: 1, y: 0 },
    Handle { x: 1, y: 1 },
    Handle { x: -1, y: 1 },
    Handle { x: -1, y: 0 },
];
/// The largest letters, as a part of the height of the video.
pub(super) const LARGEST: f32 = 1.0;
/// The least time that a new text has, near the end of the recording.
const LEAST: Duration = Duration::from_millis(500);

/// Something that is done with one text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAct {
    /// Goes to the field with its words.
    Type,
    /// Lets it begin with the picture that is shown.
    StartHere,
    /// Lets it go after that picture.
    EndHere,
    /// Puts it above the next one.
    Raise,
    Lower,
    Duplicate,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    Move,
    Resize(Handle),
}

/// A text that the pointer holds.
struct Gesture {
    drag: Drag,
    /// The text when the button went down, its box, and what it was on.
    start: TextLayer,
    rect: Rect,
    space: Space,
    /// Where the pointer was, on the stage.
    pressed: (f32, f32),
    lines: SnapLines,
    guides: Guides,
    has_moved: bool,
}

/// Where the part of a video that texts are placed on is on the stage, and its own size.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Space {
    area: StageRect,
    canvas: CanvasSize,
}

impl Space {
    /// Pixels of the video in one unit of the stage.
    fn scale(self) -> f32 {
        self.canvas.width as f32 / self.area.width.max(0.01)
    }

    fn on_stage(self, rect: Rect) -> Rect {
        let scale = self.scale();
        Rect::new(
            self.area.x + rect.x / scale,
            self.area.y + rect.y / scale,
            rect.width / scale,
            rect.height / scale,
        )
    }

    fn size(self) -> (f32, f32) {
        (self.canvas.width as f32, self.canvas.height as f32)
    }

    fn rect_of(self, text: &TextLayer, own: &TextBox) -> Rect {
        let (width, height) = self.size();
        Rect::new(
            text.x * width - own.width / 2.0,
            text.y * height - own.height / 2.0,
            own.width,
            own.height,
        )
    }
}

/// The texts while a recording is edited.
pub(super) struct Texts {
    selected: Option<String>,
    gesture: Option<Gesture>,
    /// The bar that is moved in the timeline.
    held_bar: Option<usize>,
    /// The field with the words gets the keyboard as soon as it is there.
    pub wants_typing: bool,
    pub fields: Option<Fields>,
    /// The fonts of the system, once they are known.
    pub fonts: Option<Rc<[String]>>,
    pub list: FocusHandle,
    /// The selected one in the list was moved to with a key, and may be out of view.
    pub has_moved: bool,
    /// Where the menu of the selected text opens on the stage. It never has the keyboard.
    pub mark: FocusHandle,
    /// Its menu is being opened with a key.
    pub opens_menu: bool,
    _fonts: Task<()>,
}

impl Texts {
    pub fn new(cx: &mut Context<RecordingPlayer>) -> Self {
        // Looking for them takes a while the first time.
        let found = cx.background_spawn(async { deck_recorder::font_families() });
        let _fonts = cx.spawn(async move |this, cx| {
            let fonts = found.await;
            // Fails when the player is gone.
            let _ = this.update(cx, |this, cx| {
                if let Some(editing) = &mut this.editing {
                    editing.texts.fonts = Some(fonts.into());
                    cx.notify();
                }
            });
        });
        Self {
            selected: None,
            gesture: None,
            held_bar: None,
            wants_typing: false,
            fields: None,
            fonts: None,
            list: cx.focus_handle().tab_index(0).tab_stop(true),
            has_moved: false,
            mark: cx.focus_handle(),
            opens_menu: false,
            _fonts,
        }
    }

    pub fn let_go(&mut self) {
        self.gesture = None;
        self.held_bar = None;
    }

    /// The fields may show what is no longer so.
    pub fn outdate(&mut self) {
        if let Some(fields) = &mut self.fields {
            fields.outdate();
        }
    }
}

/// What a text is called: its first line.
pub(super) fn name_of(text: &TextLayer) -> SharedString {
    let mut lines = text.text.lines().map(str::trim);
    let first = lines.find(|line| !line.is_empty());
    first.unwrap_or("Empty text").to_owned().into()
}

impl RecordingPlayer {
    fn texts(&self) -> Option<&Texts> {
        Some(&self.editing.as_ref()?.texts)
    }

    pub(super) fn texts_mut(&mut self) -> Option<&mut Texts> {
        Some(&mut self.editing.as_mut()?.texts)
    }

    /// The text that is selected.
    pub fn selected_text(&self) -> Option<&TextLayer> {
        let id = self.texts()?.selected.as_ref()?;
        self.edit.texts.iter().find(|text| text.id == *id)
    }

    /// Whether the list of texts has the keyboard.
    pub(super) fn is_on_texts(&self, window: &Window) -> bool {
        self.texts()
            .is_some_and(|texts| texts.list.is_focused(window))
    }

    fn place_of(&self, id: &str) -> Option<usize> {
        self.edit.texts.iter().position(|text| text.id == id)
    }

    /// The place in the take of the video that a text is on.
    fn tile_of(&self, text: &TextLayer) -> Option<usize> {
        let tiles = &self.take.as_ref()?.tiles;
        tiles.iter().position(|tile| tile.id == text.tile)
    }

    /// The time of the picture that is shown. At the end it is the last one that is kept.
    fn shown_time(&self) -> Duration {
        let kept = self.kept();
        let last = kept.end.saturating_sub(Duration::from_nanos(1));
        self.position.min(last).max(kept.start)
    }

    /// The size of the video of a text where it begins, in its own pixels.
    pub(super) fn canvas_of(&self, text: &TextLayer) -> CanvasSize {
        let tile = self.take.as_ref().and_then(|take| take.tile(&text.tile));
        let video = tile.and_then(|tile| tile.video_at(Duration::from_millis(text.start_ms)));
        video.map_or(CanvasSize::FULL_HD, |video| video.canvas(&self.edit))
    }

    /// The first font of the texts that is not there.
    pub(super) fn missing_font(&self) -> Option<&str> {
        let fonts = self.texts()?.fonts.as_ref()?;
        let mut used = self.edit.texts.iter().map(|text| text.font.trim());
        used.find(|font| !font.is_empty() && !fonts.iter().any(|known| known == font))
    }

    // Changing them

    /// Selects a text, or nothing. The list of them does not open by itself: it takes room from the stage, and the
    /// text would jump away below the pointer that takes hold of it.
    pub fn select_text(&mut self, id: Option<&str>, cx: &mut Context<Self>) {
        self.is_used = true;
        if let Some(texts) = self.texts_mut()
            && texts.selected.as_deref() != id
        {
            texts.selected = id.map(ToOwned::to_owned);
            texts.gesture = None;
            texts.wants_typing = false;
        }
        self.sync_timeline(cx);
        cx.notify();
    }

    /// Selects the text at this place in the edit.
    pub(super) fn pick_text(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(text) = self.edit.texts.get(at) {
            let id = text.id.clone();
            self.select_text(Some(&id), cx);
        }
    }

    /// The same, and goes where it can be seen.
    pub(super) fn go_to_text(&mut self, at: usize, cx: &mut Context<Self>) {
        self.pick_text(at, cx);
        let Some(text) = self.edit.texts.get(at) else {
            return;
        };
        let rate = self.take.as_ref().and_then(|take| take.picture_rate());
        let begins = |at: Duration| rate.map_or(at, |rate| rate.time_of(rate.index_at(at)));
        if !text.is_on(begins(self.shown_time())) {
            // The picture that begins within that millisecond.
            let start = Duration::from_millis(text.start_ms + 1);
            self.seek(begins(start), Seek::Exact, cx);
        }
    }

    /// Selects the next text in the list, or the one before.
    pub(super) fn step_text(&mut self, by: i32, cx: &mut Context<Self>) {
        let count = self.edit.texts.len();
        if count == 0 {
            return;
        }
        let now = self
            .selected_text()
            .and_then(|text| self.place_of(&text.id));
        // The list goes from the top down, and the edit from the bottom up.
        let to = match now {
            Some(now) => now.saturating_add_signed(-(by as isize)).min(count - 1),
            None => count - 1,
        };
        self.go_to_text(to, cx);
        self.reveal_text();
    }

    /// Lets the list scroll to the selected text.
    fn reveal_text(&mut self) {
        if let Some(texts) = self.texts_mut() {
            texts.has_moved = true;
        }
    }

    /// Changes a text, in a step that can be undone. Steps of the same `kind` that follow each other at once are one,
    /// and one that goes on with a drag is none.
    pub(super) fn change_text(
        &mut self,
        id: &str,
        (kind, goes_on): (&str, bool),
        change: impl FnOnce(&mut TextLayer),
        cx: &mut Context<Self>,
    ) {
        if self.is_locked() {
            return;
        }
        let mut edit = self.edit.clone();
        let Some(text) = edit.texts.iter_mut().find(|text| text.id == id) else {
            return;
        };
        change(text);
        self.change_on(edit, (kind, goes_on), cx);
    }

    /// The video that a new text goes on: the one that is shown alone, that of the selected text, or the largest.
    pub(super) fn text_target(&self) -> Option<usize> {
        let of_selected = self.selected_text().and_then(|text| self.tile_of(text));
        let videos = self.videos();
        let of_selected = of_selected.filter(|tile| videos.contains(tile));
        self.solo.or(of_selected).or_else(|| self.ranked(0))
    }

    /// Puts a new text on a video, from the picture that is shown on.
    pub fn add_text(&mut self, tile: usize, cx: &mut Context<Self>) {
        let Some(take) = self.take.clone().filter(|_| !self.is_locked()) else {
            return;
        };
        let Some(tile) = take.tiles.get(tile) else {
            return;
        };
        let latest = take.length.saturating_sub(LEAST);
        let at = self.shown_time().min(latest);
        let at = tile.video_at(at).map_or(at, |video| video.picture_time(at));
        let text = TextLayer::new(&tile.id, at, take.length);
        self.insert_text(text, None, cx);
        self.type_soon();
    }

    /// Shows the fields of the selected text, and gives the keyboard to the one with its words.
    fn type_soon(&mut self) {
        // Nobody sees them there.
        let can_type = !self.is_full_screen();
        if let Some(editing) = &mut self.editing {
            editing.tab = Tab::Text;
            editing.texts.wants_typing = can_type;
        }
    }

    /// Adds a text above another one, or above all, and selects it.
    fn insert_text(&mut self, text: TextLayer, above: Option<usize>, cx: &mut Context<Self>) {
        let id = text.id.clone();
        let mut edit = self.edit.clone();
        let at = above.map_or(edit.texts.len(), |below| below + 1);
        edit.texts.insert(at.min(edit.texts.len()), text);
        self.change_edit(edit, "", cx);
        self.select_text(Some(&id), cx);
    }

    /// Does something with a text, whoever asked for it.
    pub(super) fn act_on_text(&mut self, id: &str, act: TextAct, cx: &mut Context<Self>) {
        let Some(at) = self.place_of(id) else {
            return;
        };
        if act == TextAct::Type {
            self.select_text(Some(id), cx);
            self.type_soon();
            cx.notify();
            return;
        }
        if self.is_locked() {
            return;
        }
        let text = self.edit.texts[at].clone();
        match act {
            TextAct::Type => {}
            TextAct::StartHere | TextAct::EndHere => self.set_time_here(&text, act, cx),
            TextAct::Raise | TextAct::Lower => {
                let to = match act {
                    TextAct::Raise => at + 1,
                    _ => at.saturating_sub(1),
                };
                if to < self.edit.texts.len() {
                    let mut edit = self.edit.clone();
                    edit.texts.swap(at, to);
                    self.change_edit(edit, "", cx);
                    self.reveal_text();
                }
            }
            TextAct::Duplicate => {
                let mut copy = text.copied();
                // A little beside it, where it can be seen.
                let by = if copy.y > 0.5 { -0.05 } else { 0.05 };
                (copy.x, copy.y) = ((copy.x + 0.03).min(1.0), copy.y + by);
                self.insert_text(copy, Some(at), cx);
                self.reveal_text();
            }
            TextAct::Delete => {
                let mut edit = self.edit.clone();
                edit.texts.remove(at);
                self.change_edit(edit, "", cx);
                self.select_text(None, cx);
            }
        }
    }

    fn set_time_here(&mut self, text: &TextLayer, act: TextAct, cx: &mut Context<Self>) {
        let take = self.take.as_ref();
        let Some(rate) = take.and_then(|take| take.picture_rate()) else {
            return;
        };
        let picture = rate.index_at(self.shown_time());
        let mut time = time_of(text);
        match act {
            TextAct::StartHere => {
                let long = time.end.saturating_sub(time.start);
                time.start = rate.time_of(picture);
                if time.end < time.start + MIN_LENGTH {
                    // It was over by then, so all of it moves.
                    time.end = time.start + long;
                }
            }
            _ => time.end = rate.time_of(picture + 1).max(time.start + MIN_LENGTH),
        }
        self.set_text_time(&text.id, time, ("", false), cx);
    }

    /// Lets a text go from one time to another, both within the recording.
    pub(super) fn set_text_time(
        &mut self,
        id: &str,
        time: Range<Duration>,
        step: (&str, bool),
        cx: &mut Context<Self>,
    ) {
        let end = time.end.min(self.length());
        let start = time.start.min(end.saturating_sub(MIN_LENGTH));
        let millis = |time: Duration| u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        let change = |text: &mut TextLayer| {
            (text.start_ms, text.end_ms) = (millis(start), millis(end));
        };
        self.change_text(id, step, change, cx);
    }

    /// Puts a text on another video, at the same place.
    pub(super) fn move_text_to(&mut self, id: &str, tile: usize, cx: &mut Context<Self>) {
        let tile = self.take.as_ref().and_then(|take| take.tiles.get(tile));
        let Some(tile) = tile.map(|tile| tile.id.clone()) else {
            return;
        };
        self.change_text(id, ("", false), |text| text.tile = tile, cx);
        // Where only the old one is seen, it would be gone.
        let to = self.edit.texts.iter().find(|text| text.id == id);
        let to = to.and_then(|text| self.tile_of(text));
        if self.solo.is_some() && self.solo != to {
            self.solo = to;
            cx.notify();
        }
    }

    /// Moves the selected text by so many pixels of its video.
    pub(super) fn nudge_text(&mut self, by: (f32, f32), cx: &mut Context<Self>) {
        let Some(text) = self.selected_text().cloned() else {
            return;
        };
        let canvas = self.canvas_of(&text);
        let change = |text: &mut TextLayer| {
            text.x = (text.x + by.0 / canvas.width as f32).clamp(0.0, 1.0);
            text.y = (text.y + by.1 / canvas.height as f32).clamp(0.0, 1.0);
        };
        self.change_text(&text.id, ("nudge", false), change, cx);
    }

    // What is offered

    /// Adding a text to a video.
    pub(super) fn adding_offer(&self, tile: usize) -> Option<Offer> {
        if !self.is_editing() || self.arranging.is_some() || self.is_locked() {
            return None;
        }
        let is_target = self.text_target() == Some(tile);
        Some(Offer {
            key: key_of(Press::AddText).filter(|_| is_target),
            ..Offer::new("Add text", Act::AddText(tile))
        })
    }

    /// What can be done with a text now, in groups.
    pub(super) fn text_offers(&self, at: usize) -> Vec<Vec<Offer>> {
        let Some(text) = self.edit.texts.get(at) else {
            return Vec::new();
        };
        if !self.is_editing() || self.is_locked() {
            return Vec::new();
        }
        let offer = |title: &'static str, act: TextAct| Offer {
            key: key_of(Press::Text(act)),
            is_danger: act == TextAct::Delete,
            ..Offer::new(title, Act::Text(text.id.clone(), act))
        };
        let mut order = Vec::new();
        if at + 1 < self.edit.texts.len() {
            order.push(offer("Bring forward", TextAct::Raise));
        }
        if at > 0 {
            order.push(offer("Send backward", TextAct::Lower));
        }
        let tiles = self.take.iter().flat_map(|take| take.tiles.iter());
        let others = tiles.enumerate().filter(|(_, tile)| tile.id != text.tile);
        let others = others.map(|(tile, video)| {
            let title = format!("Move to {}", video.label);
            Offer::new(title, Act::MoveTextTo(text.id.clone(), tile))
        });
        vec![
            vec![
                offer("Edit text", TextAct::Type),
                offer("Duplicate", TextAct::Duplicate),
            ],
            vec![
                offer("Start here", TextAct::StartHere),
                offer("End here", TextAct::EndHere),
            ],
            order,
            others.collect(),
            vec![offer("Delete", TextAct::Delete)],
        ]
    }

    // The timeline

    pub(super) fn text_bars(&self) -> Vec<Bar> {
        let selected = self.texts().and_then(|texts| texts.selected.as_ref());
        let bars = self.edit.texts.iter().map(|text| Bar {
            title: name_of(text),
            time: time_of(text),
            is_selected: selected == Some(&text.id),
        });
        bars.collect()
    }

    pub(super) fn bar_menu(cx: &Context<Self>) -> BarMenu {
        let player = cx.weak_entity();
        Rc::new(move |bar, menu, cx| Self::entry_menu(&player, Entry::Text(bar), menu, cx))
    }

    pub(super) fn move_bar(
        &mut self,
        bar: usize,
        time: Range<Duration>,
        is_held: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.edit.texts.get(bar).map(|text| text.id.clone()) else {
            return;
        };
        let held = is_held.then_some(bar);
        let before = self
            .texts_mut()
            .and_then(|texts| std::mem::replace(&mut texts.held_bar, held));
        // All of a drag is one step back.
        let goes_on = is_held && before == held;
        self.set_text_time(&id, time, ("", goes_on), cx);
    }

    // The stage

    /// Where the texts of a video go that is at `rect` on the stage. A file of another shape than the largest one of
    /// its video has black borders, and its texts are placed between them.
    fn space_of(&self, tile: usize, rect: StageRect) -> Option<Space> {
        let tile = self.take.as_ref()?.tiles.get(tile)?;
        let video = tile.video_at(self.shown_time())?;
        let (width, height) = tile.size()?;
        let largest = EditedVideo {
            picture: PictureInfo {
                width,
                height,
                ..video.picture
            },
            ..video
        };
        let (all, canvas) = (largest.canvas(&self.edit), video.canvas(&self.edit));
        let shown = rect.fitted((all.width, all.height));
        Some(Space {
            area: shown.fitted((canvas.width, canvas.height)),
            canvas,
        })
    }

    pub(super) fn holds_text(&self) -> bool {
        self.texts().is_some_and(|texts| texts.gesture.is_some())
    }

    /// Takes hold of a text that is on the stage.
    fn take_text(
        &mut self,
        (tile, at): (usize, usize),
        drag: Drag,
        event: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        self.pick_text(at, cx);
        let (videos, places) = self.places(self.size);
        let place = places.iter().find(|place| videos[place.input] == tile);
        let space = place.and_then(|place| self.space_of(tile, place.rect));
        let (Some(space), Some(text)) = (space, self.edit.texts.get(at).cloned()) else {
            return;
        };
        let boxes = self.boxes.get(&tile).map_or(&[][..], |boxes| boxes);
        let rects = boxes.iter().filter_map(|own| {
            let mut texts = self.edit.texts.iter();
            let text = texts.find(|text| text.id == own.id)?;
            Some((&own.id, space.rect_of(text, own)))
        });
        let rects: Vec<_> = rects.collect();
        let Some((_, rect)) = rects.iter().find(|(id, _)| **id == text.id) else {
            return;
        };
        let others = rects.iter().filter(|(id, _)| **id != text.id);
        let gesture = Gesture {
            drag,
            rect: *rect,
            space,
            pressed: self.on_stage(event.position),
            lines: SnapLines::new(space.size(), others.map(|(_, rect)| *rect)),
            guides: Guides::default(),
            has_moved: false,
            start: text,
        };
        if !self.is_locked()
            && let Some(editing) = &mut self.editing
        {
            editing.begin_drag();
            editing.texts.gesture = Some(gesture);
        }
    }

    pub(super) fn drag_text(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        // The button went up where nobody saw it, such as outside of the window.
        if event.pressed_button != Some(MouseButton::Left) {
            self.drop_text(cx);
            return;
        }
        let at = self.on_stage(event.position);
        let Some(texts) = self.texts_mut() else {
            return;
        };
        let Some(gesture) = &mut texts.gesture else {
            return;
        };
        let by = (at.0 - gesture.pressed.0, at.1 - gesture.pressed.1);
        if !gesture.has_moved && by.0.abs().max(by.1.abs()) < SHAKE {
            return;
        }
        let goes_on = std::mem::replace(&mut gesture.has_moved, true);
        let modifiers = event.modifiers;
        let is_free = modifiers.secondary(cx) || modifiers.alt;
        let scale = gesture.space.scale();
        let reach = if is_free { 0.0 } else { SNAP_REACH * scale };
        let by = (by.0 * scale, by.1 * scale);
        let (rect, guides) = match gesture.drag {
            Drag::Move => moved(gesture.rect, by, &gesture.lines, reach),
            Drag::Resize(handle) => resized(gesture.rect, handle, by, true, &gesture.lines, reach),
        };
        gesture.guides = guides;
        let changed = match gesture.drag {
            Drag::Move => placed(&gesture.start, rect, gesture.space.canvas),
            Drag::Resize(handle) => fitted(
                &gesture.start,
                handle,
                (gesture.rect, rect),
                gesture.space.canvas,
            ),
        };
        let id = changed.id.clone();
        self.change_text(&id, ("", goes_on), |text| *text = changed, cx);
        cx.notify();
    }

    pub(super) fn drop_text(&mut self, cx: &mut Context<Self>) {
        if let Some(texts) = self.texts_mut()
            && texts.gesture.take().is_some()
        {
            cx.notify();
        }
    }

    /// Escape gives up a drag, and then the selection. False if there is neither.
    pub(super) fn leave_text_by_one(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(editing) = &mut self.editing else {
            return false;
        };
        if editing.texts.gesture.take().is_some() {
            if let Some(before) = editing.give_up_drag() {
                self.edit = before;
                self.edited(cx);
            }
            cx.notify();
            return true;
        }
        if self.selected_text().is_none() {
            return false;
        }
        self.select_text(None, cx);
        true
    }

    /// Whether the selected text has a box on the stage now.
    fn is_text_on_stage(&self) -> bool {
        let Some(text) = self.selected_text() else {
            return false;
        };
        let tile = (self.tile_of(text)).filter(|tile| self.videos().contains(tile));
        let tile = tile.filter(|tile| self.solo.is_none_or(|solo| solo == *tile));
        let boxes = tile.and_then(|tile| self.boxes.get(&tile));
        boxes.is_some_and(|boxes| boxes.iter().any(|own| own.id == text.id))
    }

    /// Opens the menu of the selected text where it is: on the stage, or at its bar if another time is shown. False if
    /// none is selected.
    pub(super) fn open_text_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.arranging.is_some() || self.selected_text().is_none() {
            return false;
        }
        let is_on_stage = self.is_text_on_stage();
        let Some(editing) = &mut self.editing else {
            return false;
        };
        if std::mem::replace(&mut editing.texts.opens_menu, true) {
            // It came back from there: nothing is drawn yet that could open it.
            return false;
        }
        let mark = match is_on_stage {
            true => editing.texts.mark.clone(),
            false => editing.timeline.read(cx).bar_mark().clone(),
        };
        let player = cx.weak_entity();
        // The menu asks the player what it offers.
        window.defer(cx, move |window, cx| {
            mark.dispatch_action(&ShowContextMenu, window, cx);
            // Fails when the player is gone.
            let _ = player.update(cx, |player, _| {
                if let Some(texts) = player.texts_mut() {
                    texts.opens_menu = false;
                }
            });
        });
        true
    }

    /// What surrounds the texts on a video that is at `rect` on the stage, and the handles of the selected one. Those
    /// stand out from the video and go above all others.
    pub(super) fn render_texts(
        &self,
        tile: usize,
        rect: StageRect,
        cx: &mut Context<Self>,
    ) -> [Vec<AnyElement>; 2] {
        let Some(texts) = self.texts() else {
            return Default::default();
        };
        let Some(space) = self.space_of(tile, rect) else {
            return Default::default();
        };
        let mut parts = Vec::new();
        let mut selected = None;
        for own in self.boxes.get(&tile).into_iter().flatten() {
            let Some(at) = self.place_of(&own.id) else {
                continue;
            };
            let text = &self.edit.texts[at];
            let shown = space.on_stage(space.rect_of(text, own));
            let is_selected = texts.selected.as_ref() == Some(&text.id);
            if is_selected {
                selected = Some((at, shown));
            }
            parts.push(self.render_text(tile, at, shown, is_selected, cx));
        }
        let Some((at, shown)) = selected else {
            return [parts, Vec::new()];
        };
        let mut above = self.render_guides(space, cx);
        if !self.is_locked() {
            let around = roomy(shown);
            let handles = HANDLES.map(|handle| self.render_handle((tile, at), handle, around, cx));
            above.extend(handles);
        }
        [parts, above]
    }

    fn render_text(
        &self,
        tile: usize,
        at: usize,
        shown: Rect,
        is_selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let hidden = tokens.accent.opacity(0.0);
        let hovered = tokens.accent.opacity(0.6);
        // Two lines side by side, one of which can be seen on any picture.
        let (outer, inner) = match is_selected {
            true => (tokens.accent, tokens.on_accent),
            false => (hidden, hidden),
        };
        let player = cx.weak_entity();
        let mark = self.texts().filter(|_| is_selected);
        div()
            .id(("text-box", at))
            .role(Role::Button)
            .aria_label(format!(
                "Text \u{201c}{}\u{201d}",
                name_of(&self.edit.texts[at])
            ))
            .aria_selected(is_selected)
            .test_support()
            .absolute()
            .left(u(shown.x))
            .top(u(shown.y))
            .w(u(shown.width))
            .h(u(shown.height))
            // The video below would be shown alone by the click.
            .occlude()
            .cursor(CursorStyle::OpenHand)
            .border_1()
            .border_color(outer)
            .when(!is_selected, |this| {
                this.hover(move |style| style.border_color(hovered))
            })
            .child(div().size_full().border_1().border_color(inner))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.focus.focus(window, cx);
                    this.take_text((tile, at), Drag::Move, event, cx);
                    if event.click_count == 2
                        && let Some(id) = this.selected_text().map(|text| text.id.clone())
                    {
                        this.drop_text(cx);
                        this.act_on_text(&id, TextAct::Type, cx);
                    }
                }),
            )
            .entry_menu_of(
                player.clone(),
                mark.map(|texts| &texts.mark),
                |this, window, cx| {
                    // After the menu the keys are about the text.
                    this.focus.focus(window, cx);
                    window.prevent_default();
                    cx.notify();
                },
                move |_, menu, _, cx| Self::entry_menu(&player, Entry::Text(at), menu, cx),
            )
            .into_any_element()
    }

    /// The lines that the text has snapped to.
    fn render_guides(&self, space: Space, cx: &App) -> Vec<AnyElement> {
        let gesture = self.texts().and_then(|texts| texts.gesture.as_ref());
        let guides = gesture.map(|gesture| gesture.guides).unwrap_or_default();
        let (area, scale) = (space.area, space.scale());
        let line = || div().absolute().bg(cx.tokens().accent);
        let across = guides.x.map(|x| {
            let line = line().left(u(area.x + x / scale)).top(u(area.y));
            line.w(px(1.0)).h(u(area.height)).into_any_element()
        });
        let down = guides.y.map(|y| {
            let line = line().left(u(area.x)).top(u(area.y + y / scale));
            line.w(u(area.width)).h(px(1.0)).into_any_element()
        });
        across.into_iter().chain(down).collect()
    }

    fn render_handle(
        &self,
        text: (usize, usize),
        handle: Handle,
        shown: Rect,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tokens = cx.tokens();
        let (x, y) = handle.on(shown);
        let cursor = match (handle.x, handle.y) {
            (_, 0) => CursorStyle::ResizeLeftRight,
            (x, y) if x == y => CursorStyle::ResizeUpLeftDownRight,
            _ => CursorStyle::ResizeUpRightDownLeft,
        };
        div()
            .id(SharedString::from(format!("text-handle-{}", handle.name())))
            .test_support()
            .absolute()
            .left(u(x - HANDLE / 2.0))
            .top(u(y - HANDLE / 2.0))
            .size(u(HANDLE))
            .occlude()
            .rounded(px(2.0))
            .bg(tokens.accent)
            .border_1()
            .border_color(tokens.on_accent)
            .cursor(cursor)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.focus.focus(window, cx);
                    this.take_text(text, Drag::Resize(handle), event, cx);
                }),
            )
            .into_any_element()
    }
}

/// What the handles of a text are around: its box, or more if they would cover it and each other.
fn roomy(shown: Rect) -> Rect {
    let least = |length: f32, wanted: f32| ((wanted - length) / 2.0).max(0.0);
    let (across, down) = (
        least(shown.width, 6.0 * HANDLE),
        least(shown.height, 3.5 * HANDLE),
    );
    let beside = if down > 0.0 { HANDLE / 2.0 } else { 0.0 };
    let across = across.max(beside);
    Rect::new(
        shown.x - across,
        shown.y - down,
        shown.width + across * 2.0,
        shown.height + down * 2.0,
    )
}

/// When a text is on.
pub(super) fn time_of(text: &TextLayer) -> Range<Duration> {
    let start = Duration::from_millis(text.start_ms);
    start..Duration::from_millis(text.end_ms).max(start)
}

/// A text with its box at `rect`.
fn placed(text: &TextLayer, rect: Rect, canvas: CanvasSize) -> TextLayer {
    let share = |start: f32, length: f32, all: u32| {
        // Its middle stays on the video, or nobody would find it again.
        ((start + length / 2.0) / all.max(1) as f32).clamp(0.0, 1.0)
    };
    TextLayer {
        x: share(rect.x, rect.width, canvas.width),
        y: share(rect.y, rect.height, canvas.height),
        ..text.clone()
    }
}

/// A text whose box was pulled from one rectangle to another at a handle. The opposite corner stays where it is.
fn fitted(
    text: &TextLayer,
    handle: Handle,
    (from, to): (Rect, Rect),
    canvas: CanvasSize,
) -> TextLayer {
    let mut new = text.clone();
    if !handle.is_corner() {
        new.wrap_box(to.width, canvas);
        return placed(&new, to, canvas);
    }
    let least = 4.0 / canvas.height.max(1) as f32;
    new.height = (text.height * to.height / from.height.max(1.0)).clamp(least, LARGEST);
    let scale = new.height / text.height.max(least);
    new.wrap = text.wrap * scale;
    let (width, height) = (from.width * scale, from.height * scale);
    let start = |start: f32, before: f32, now: f32, side: i8| match side < 0 {
        true => start + before - now,
        false => start,
    };
    let rect = Rect::new(
        start(from.x, from.width, width, handle.x),
        start(from.y, from.height, height, handle.y),
        width,
        height,
    );
    placed(&new, rect, canvas)
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    const CANVAS: CanvasSize = CanvasSize::new(1000, 500);

    fn text() -> TextLayer {
        let mut text = TextLayer::new("a", Duration::ZERO, Duration::from_secs(9));
        (text.x, text.y, text.height) = (0.5, 0.5, 0.1);
        text
    }

    #[test]
    fn a_text_keeps_its_middle_on_the_video() {
        let moved = placed(&text(), Rect::new(100.0, 50.0, 200.0, 100.0), CANVAS);
        assert_eq!((moved.x, moved.y), (0.2, 0.2));
        let moved = placed(&text(), Rect::new(-900.0, 700.0, 200.0, 100.0), CANVAS);
        assert_eq!((moved.x, moved.y), (0.0, 1.0));
    }

    #[test]
    fn a_corner_changes_the_letters_and_a_side_the_lines() {
        let from = Rect::new(400.0, 200.0, 200.0, 100.0);
        let mut start = text();
        start.wrap = 0.2;
        let to = Rect::new(400.0, 200.0, 400.0, 200.0);
        let larger = fitted(&start, Handle { x: 1, y: 1 }, (from, to), CANVAS);
        assert_eq!((larger.height, larger.wrap), (0.2, 0.4));
        assert_eq!((larger.x, larger.y), (0.6, 0.6));
        // At the other corner it grows to the other side.
        let to = Rect::new(200.0, 100.0, 400.0, 200.0);
        let larger = fitted(&start, Handle { x: -1, y: -1 }, (from, to), CANVAS);
        assert_eq!((larger.x, larger.y), (0.4, 0.4));
        // It never gets larger than the video.
        let to = Rect::new(400.0, 200.0, 40_000.0, 20_000.0);
        let larger = fitted(&start, Handle { x: 1, y: 1 }, (from, to), CANVAS);
        assert_eq!(larger.height, LARGEST);

        let to = Rect::new(400.0, 200.0, 326.0, 100.0);
        let wider = fitted(&start, Handle { x: 1, y: 0 }, (from, to), CANVAS);
        assert_eq!(wider.height, start.height);
        // Without the space around the letters, a quarter of their size on each side.
        assert_eq!(wider.wrap, 0.3);
        assert_eq!((wider.x, wider.y), (0.563, 0.5));
    }

    #[test]
    fn a_text_is_called_by_its_first_line() {
        let mut own = text();
        own.text = "\n  Hello \nyou".into();
        assert_eq!(name_of(&own), "Hello");
        own.text = " ".into();
        assert_eq!(name_of(&own), "Empty text");
    }
}
