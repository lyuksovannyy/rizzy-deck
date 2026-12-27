use super::Backend;
use crate::display::{Display, Point, Rect};
use crate::error::{InputError, Result};
use deck_core::keys::{Key, MouseButton};
use parking_lot::Mutex;
use std::sync::Arc;

/// One event that a [`Recorder`] got.
#[derive(Debug, Clone, PartialEq)]
pub enum SimulatedEvent {
    /// A key, and whether it went down.
    Key(Key, bool),
    /// A mouse button, and whether it went down.
    Button(MouseButton, bool),
    /// The pointer went to a point of the desktop.
    MoveTo(Point),
    /// The pointer moved by this much.
    Move(i32, i32),
    /// The wheel turned by this many notches, horizontally and vertically.
    Scroll(f64, f64),
    /// Text was typed.
    Text(String),
}

/// A [`Backend`] that writes events down instead of sending them, for tests and dry runs. Clones
/// share the events. It has two displays side by side, `TEST-1` and `TEST-2`, of 1920 by 1080.
#[derive(Debug, Clone, Default)]
pub struct Recorder(Arc<Mutex<State>>);

#[derive(Debug, Default)]
struct State {
    events: Vec<SimulatedEvent>,
    fail_on: Option<SimulatedEvent>,
    at_once: Option<usize>,
}

impl Recorder {
    /// An empty one.
    pub fn new() -> Self {
        Self::default()
    }

    /// The events so far.
    pub fn events(&self) -> Vec<SimulatedEvent> {
        self.0.lock().events.clone()
    }

    /// Removes the events so far and returns them.
    pub fn take(&self) -> Vec<SimulatedEvent> {
        std::mem::take(&mut self.0.lock().events)
    }

    /// Makes this event fail until it is set to something else.
    pub fn fail_on(&self, event: Option<SimulatedEvent>) {
        self.0.lock().fail_on = event;
    }

    /// Makes it take [strokes](crate::InputSimulator::strokes) in one go, as Windows does, and fail
    /// after this many events.
    pub fn take_at_once(&self, events: Option<usize>) {
        self.0.lock().at_once = events;
    }

    fn push(&self, event: SimulatedEvent) -> Result<()> {
        let mut state = self.0.lock();
        if state.fail_on.as_ref() == Some(&event) {
            return Err(InputError::service("recorder", "asked to fail"));
        }
        state.events.push(event);
        Ok(())
    }
}

impl Backend for Recorder {
    fn name(&self) -> &'static str {
        "recorder"
    }

    fn key(&mut self, key: Key, down: bool) -> Result<()> {
        self.push(SimulatedEvent::Key(key, down))
    }

    fn takes_at_once(&self, _keys: &[(Key, bool)]) -> bool {
        self.0.lock().at_once.is_some()
    }

    fn keys_at_once(&mut self, keys: &[(Key, bool)]) -> (usize, Result<()>) {
        let most = self.0.lock().at_once.unwrap_or_default();
        for (index, (key, down)) in keys.iter().enumerate() {
            if index == most {
                return (index, Err(InputError::service("recorder", "asked to fail")));
            }
            if let Err(error) = self.key(*key, *down) {
                return (index, Err(error));
            }
        }
        (keys.len(), Ok(()))
    }

    fn button(&mut self, button: MouseButton, down: bool) -> Result<()> {
        self.push(SimulatedEvent::Button(button, down))
    }

    fn move_to(&mut self, point: Point, _desktop: Rect) -> Result<()> {
        self.push(SimulatedEvent::MoveTo(point))
    }

    fn move_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        self.push(SimulatedEvent::Move(dx, dy))
    }

    fn scroll(&mut self, dx: f64, dy: f64) -> Result<()> {
        self.push(SimulatedEvent::Scroll(dx, dy))
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.push(SimulatedEvent::Text(text.into()))
    }

    /// Where it was moved to last, or the top left corner.
    fn pointer(&mut self) -> Result<Point> {
        let state = self.0.lock();
        let mut events = state.events.iter().rev();
        Ok(events
            .find_map(|event| match event {
                SimulatedEvent::MoveTo(point) => Some(*point),
                _ => None,
            })
            .unwrap_or_default())
    }

    fn displays(&mut self) -> Result<Vec<Display>> {
        Ok([0.0, 1.0]
            .map(|index| Display {
                name: format!("TEST-{}", index + 1.0),
                description: String::new(),
                primary: index == 0.0,
                rect: Rect {
                    x: index * 1920.0,
                    y: 0.0,
                    width: 1920.0,
                    height: 1080.0,
                },
                pixel_width: 1920,
                pixel_height: 1080,
                scale: 1.0,
            })
            .into())
    }
}
