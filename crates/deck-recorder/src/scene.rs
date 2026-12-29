//! What a scene is made of. Saved as one JSON file.
//!
//! Coordinates are canvas pixels with the origin at the top left. An item is a box at
//! [`SceneItem::position`] of [`SceneItem::size`]; its picture is cropped, flipped, rotated and then
//! fitted into that box, so rotating an item does not move the box.

use crate::error::RecorderError;
use crate::pacing::FrameRate;
use deck_core::color::Rgb;
use deck_core::media::{SourceId, SourceKind};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) fn new_id(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_nanos() as u64);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{nanos:x}-{count:x}")
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident, $prefix:literal) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            /// An id from its text.
            pub fn new(id: impl Into<String>) -> Self {
                Self(id.into())
            }

            /// A new one that no other scene or item has.
            pub fn unique() -> Self {
                Self(new_id($prefix))
            }

            /// The text.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.pad(&self.0)
            }
        }
    };
}

id_type!(
    /// Identifies a [`Scene`].
    SceneId,
    "scene"
);
id_type!(
    /// Identifies a [`SceneItem`].
    ItemId,
    "item"
);

/// A size in canvas pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CanvasSize {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
}

impl CanvasSize {
    /// 1920x1080.
    pub const FULL_HD: Self = Self::new(1920, 1080);
    /// The largest side a canvas may have.
    pub const MAX_SIDE: u32 = 8192;

    /// A size.
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }

    /// The size a video of this has: encoders need even sides.
    pub const fn even(self) -> Self {
        Self::new(
            self.width.next_multiple_of(2),
            self.height.next_multiple_of(2),
        )
    }
}

/// A point on the canvas, which may lie outside of it.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct Position {
    /// Pixels from the left edge.
    pub x: f32,
    /// Pixels from the top edge.
    pub y: f32,
}

/// The size of an item's box.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ItemSize {
    /// Pixels across.
    pub width: f32,
    /// Pixels down.
    pub height: f32,
}

/// How much to cut off each side of the source, as fractions of its width or height, so that a crop
/// still fits after a window or stream changes its resolution.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Crop {
    /// Fraction of the width cut off at the left.
    pub left: f32,
    /// Fraction of the height cut off at the top.
    pub top: f32,
    /// Fraction of the width cut off at the right.
    pub right: f32,
    /// Fraction of the height cut off at the bottom.
    pub bottom: f32,
}

impl Crop {
    /// Whether nothing is cut off.
    pub fn is_none(&self) -> bool {
        *self == Self::default()
    }
}

/// A clockwise turn in steps of 90 degrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(try_from = "u16", into = "u16")]
pub enum Rotation {
    /// Upright.
    #[default]
    None,
    /// 90 degrees clockwise.
    Quarter,
    /// Upside down.
    Half,
    /// 270 degrees clockwise.
    ThreeQuarters,
}

impl Rotation {
    /// The next step clockwise.
    #[must_use]
    pub const fn turned(self) -> Self {
        match self {
            Self::None => Self::Quarter,
            Self::Quarter => Self::Half,
            Self::Half => Self::ThreeQuarters,
            Self::ThreeQuarters => Self::None,
        }
    }
}

impl From<Rotation> for u16 {
    fn from(rotation: Rotation) -> Self {
        match rotation {
            Rotation::None => 0,
            Rotation::Quarter => 90,
            Rotation::Half => 180,
            Rotation::ThreeQuarters => 270,
        }
    }
}

impl TryFrom<u16> for Rotation {
    type Error = String;

    fn try_from(degrees: u16) -> Result<Self, String> {
        match degrees {
            0 => Ok(Self::None),
            90 => Ok(Self::Quarter),
            180 => Ok(Self::Half),
            270 => Ok(Self::ThreeQuarters),
            _ => Err(format!("{degrees} is not a multiple of 90 below 360")),
        }
    }
}

/// Mirroring, applied to the source before the rotation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Flip {
    /// Swap left and right.
    pub horizontal: bool,
    /// Swap top and bottom.
    pub vertical: bool,
}

/// How a picture fills a box of another shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    /// All of it is visible, with empty space at two sides.
    #[default]
    Contain,
    /// The box is full, with two sides of the picture cut off.
    Cover,
    /// The box is full and the picture distorted.
    Stretch,
}

/// Where lines of text begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextAlign {
    /// At the left.
    #[default]
    Left,
    /// Centered.
    Center,
    /// At the right.
    Right,
}

/// Text to draw.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct TextSource {
    /// The text; lines are split at line breaks.
    pub text: String,
    /// A font family; empty for the system's sans-serif font.
    pub font: String,
    /// Font size in pixels.
    pub size: u32,
    /// Bold letters.
    pub bold: bool,
    /// Slanted letters.
    pub italic: bool,
    /// The color of the letters.
    pub color: Rgb,
    /// Where lines begin.
    pub align: TextAlign,
    /// Width in pixels at which lines wrap; zero for never.
    pub wrap_width: u32,
}

impl Default for TextSource {
    fn default() -> Self {
        Self {
            text: String::new(),
            font: String::new(),
            size: 64,
            bold: false,
            italic: false,
            color: Rgb::new(255, 255, 255),
            align: TextAlign::Left,
            wrap_width: 0,
        }
    }
}

/// What a test source shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestPattern {
    /// Color bars with a moving line.
    #[default]
    Bars,
    /// Black, and white for the first 100 ms of every second of the media clock. Together with the
    /// audio source `test:beep` it shows whether sound and picture are in sync.
    Flash,
}

/// Which picture an item shows, and how to find it again after a restart.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SourceSpec {
    /// A monitor.
    Display {
        /// Its id.
        id: SourceId,
    },
    /// A window.
    Window {
        /// Its id, which most systems give out anew every time.
        id: SourceId,
        /// Its title when it was chosen, to find it again.
        #[serde(default)]
        title: String,
    },
    /// A camera.
    Camera {
        /// Its id.
        id: SourceId,
    },
    /// A picture file.
    Image {
        /// Where it is.
        path: PathBuf,
    },
    /// A solid color. It fills the item's box whatever the fit mode.
    Color {
        /// The color.
        color: Rgb,
    },
    /// Text.
    Text(TextSource),
    /// A made-up moving picture.
    TestPattern {
        /// What it shows.
        #[serde(default)]
        pattern: TestPattern,
        /// Pixels across.
        width: u32,
        /// Pixels down.
        height: u32,
        /// Frames per second.
        fps: FrameRate,
    },
    /// The camera of somebody in a Discord call.
    DiscordCamera {
        /// Whose.
        user_id: String,
    },
    /// The screen share of somebody in a Discord call.
    DiscordStream {
        /// Whose.
        user_id: String,
    },
}

impl SourceSpec {
    /// What kind of source it is. A test pattern counts as a display.
    pub const fn kind(&self) -> SourceKind {
        match self {
            Self::Display { .. } | Self::TestPattern { .. } => SourceKind::Display,
            Self::Window { .. } => SourceKind::Window,
            Self::Camera { .. } => SourceKind::Camera,
            Self::Image { .. } => SourceKind::Image,
            Self::Color { .. } => SourceKind::Color,
            Self::Text(_) => SourceKind::Text,
            Self::DiscordCamera { .. } => SourceKind::DiscordCamera,
            Self::DiscordStream { .. } => SourceKind::DiscordStream,
        }
    }

    /// Whether it is something that moves by itself: a screen, a window, a camera or a stream.
    pub const fn is_live(&self) -> bool {
        !matches!(
            self,
            Self::Image { .. } | Self::Color { .. } | Self::Text(_)
        )
    }

    /// Whether two pictures of it in a row are ever the same. Those of a camera are not: its noise is
    /// different in every one, so looking for equal ones would only cost time.
    pub const fn can_stand_still(&self) -> bool {
        !matches!(self, Self::Camera { .. } | Self::DiscordCamera { .. })
    }

    /// Whether both are the same source. A window stays the same when its title changes.
    pub fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Window { id, .. }, Self::Window { id: other, .. }) => id == other,
            _ => self == other,
        }
    }

    /// The Discord user it belongs to.
    pub fn user_id(&self) -> Option<&str> {
        match self {
            Self::DiscordCamera { user_id } | Self::DiscordStream { user_id } => Some(user_id),
            _ => None,
        }
    }
}

const fn yes() -> bool {
    true
}

const fn one() -> f32 {
    1.0
}

/// A source placed in a scene.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneItem {
    /// Its id.
    pub id: ItemId,
    /// A name for the list of items; may be empty.
    #[serde(default)]
    pub name: String,
    /// What it shows.
    pub source: SourceSpec,
    /// The top left corner of its box.
    #[serde(default)]
    pub position: Position,
    /// The size of its box.
    pub size: ItemSize,
    /// What to cut off the source.
    #[serde(default)]
    pub crop: Crop,
    /// How it is turned.
    #[serde(default)]
    pub rotation: Rotation,
    /// How it is mirrored.
    #[serde(default)]
    pub flip: Flip,
    /// From 0, invisible, to 1.
    #[serde(default = "one")]
    pub opacity: f32,
    /// How the picture fills the box.
    #[serde(default)]
    pub fit: FitMode,
    /// Radius of the picture's corners.
    #[serde(default)]
    pub corner_radius: f32,
    /// Whether it is drawn, and its source open.
    #[serde(default = "yes")]
    pub visible: bool,
    /// Protected from changes in the editor. The recorder ignores it.
    #[serde(default)]
    pub locked: bool,
}

impl SceneItem {
    /// An item in a box.
    pub fn new(source: SourceSpec, x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            id: ItemId::unique(),
            name: String::new(),
            source,
            position: Position { x, y },
            size: ItemSize { width, height },
            crop: Crop::default(),
            rotation: Rotation::None,
            flip: Flip::default(),
            opacity: 1.0,
            fit: FitMode::Contain,
            corner_radius: 0.0,
            visible: true,
            locked: false,
        }
    }
}

/// A picture made of several sources.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scene {
    /// Its id.
    pub id: SceneId,
    /// Its name.
    pub name: String,
    /// The size of the picture. Odd sides are rounded up to even ones when recorded.
    pub canvas: CanvasSize,
    /// Frames per second.
    pub fps: FrameRate,
    /// What is seen where no item is.
    pub background: Rgb,
    /// The items from the bottom to the top.
    pub items: Vec<SceneItem>,
}

impl Scene {
    /// An empty black 1080p60 scene.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            id: SceneId::unique(),
            name: name.into(),
            canvas: CanvasSize::FULL_HD,
            fps: FrameRate::FPS_60,
            background: Rgb::new(0, 0, 0),
            items: Vec::new(),
        }
    }

    /// Adds an item on top.
    #[must_use]
    pub fn with_item(mut self, item: SceneItem) -> Self {
        self.items.push(item);
        self
    }

    fn check(&self) -> Result<(), RecorderError> {
        let CanvasSize { width, height } = self.canvas;
        let sane = 2..=CanvasSize::MAX_SIDE;
        if !sane.contains(&width) || !sane.contains(&height) {
            return Err(RecorderError::InvalidScene(format!(
                "{} is {width}x{height}, sides must be 2 to {} pixels",
                self.name,
                CanvasSize::MAX_SIDE
            )));
        }
        Ok(())
    }
}

/// All scenes and which one is on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneCollection {
    /// The scenes in the order the user gave them.
    pub scenes: Vec<Scene>,
    /// The scene that is on.
    pub active: SceneId,
}

impl Default for SceneCollection {
    fn default() -> Self {
        let scene = Scene::new("Scene 1");
        Self {
            active: scene.id.clone(),
            scenes: vec![scene],
        }
    }
}

impl SceneCollection {
    /// A collection with one scene.
    pub fn of(scene: Scene) -> Self {
        Self {
            active: scene.id.clone(),
            scenes: vec![scene],
        }
    }

    /// Loads it, or gives the default one if there is no file yet.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, RecorderError> {
        let loaded: Self = match deck_core::fs::load_json(path) {
            Ok(loaded) => loaded,
            Err(error) if error.is_not_found() => return Ok(Self::default()),
            Err(error) => return Err(error.into()),
        };
        loaded.validated()
    }

    /// Saves it. A crash leaves the old file or the new one.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), RecorderError> {
        Ok(deck_core::fs::save_json(path, self)?)
    }

    /// Checks sizes and ids. An unknown active scene becomes the first one, and no scenes the
    /// default ones. Where two items of a scene have the same id, as a copied item does, the later
    /// one gets a new id.
    pub fn validated(mut self) -> Result<Self, RecorderError> {
        let Some(first) = self.scenes.first() else {
            return Ok(Self::default());
        };
        if self.scene(&self.active).is_none() {
            self.active = first.id.clone();
        }
        for scene in &mut self.scenes {
            let mut ids = HashSet::new();
            for item in &mut scene.items {
                if !ids.insert(item.id.clone()) {
                    item.id = ItemId::unique();
                    ids.insert(item.id.clone());
                }
            }
        }
        let mut ids = HashSet::new();
        for scene in &self.scenes {
            scene.check()?;
            if !ids.insert(&scene.id) {
                return Err(RecorderError::InvalidScene(format!(
                    "two scenes have the id {}",
                    scene.id
                )));
            }
        }
        Ok(self)
    }

    /// The scene with this id.
    pub fn scene(&self, id: &SceneId) -> Option<&Scene> {
        self.scenes.iter().find(|scene| scene.id == *id)
    }

    /// The scene that is on.
    pub fn active_scene(&self) -> Option<&Scene> {
        self.scene(&self.active)
    }

    /// The scene with this id, or else with this name in any case.
    pub fn find(&self, id_or_name: &str) -> Option<&Scene> {
        let by_id = self.scenes.iter().find(|s| s.id.as_str() == id_or_name);
        by_id.or_else(|| {
            let wanted = id_or_name.to_lowercase();
            self.scenes.iter().find(|s| s.name.to_lowercase() == wanted)
        })
    }

    /// The scene after the active one, going around at the end.
    pub fn next(&self) -> Option<&Scene> {
        let at = self.scenes.iter().position(|s| s.id == self.active);
        self.scenes
            .get(at.map_or(0, |at| (at + 1) % self.scenes.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn every_source() -> Vec<SourceSpec> {
        vec![
            SourceSpec::Display { id: "DP-1".into() },
            SourceSpec::Window {
                id: "w1".into(),
                title: "Editor".into(),
            },
            SourceSpec::Camera { id: "cam".into() },
            SourceSpec::Image {
                path: "/tmp/logo.png".into(),
            },
            SourceSpec::Color {
                color: Rgb::new(1, 2, 3),
            },
            SourceSpec::Text(TextSource {
                text: "Hi".into(),
                ..TextSource::default()
            }),
            SourceSpec::TestPattern {
                pattern: TestPattern::Flash,
                width: 64,
                height: 48,
                fps: FrameRate::FPS_30,
            },
            SourceSpec::DiscordCamera {
                user_id: "1".into(),
            },
            SourceSpec::DiscordStream {
                user_id: "2".into(),
            },
        ]
    }

    #[test]
    fn saves_and_loads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scenes.json");
        assert_eq!(SceneCollection::load(&path).unwrap().scenes.len(), 1);

        let mut scene = Scene::new("Main");
        for source in every_source() {
            let mut item = SceneItem::new(source, 1.5, -2.0, 300.0, 200.0);
            item.rotation = Rotation::Quarter;
            item.flip.horizontal = true;
            item.crop.left = 0.25;
            item.fit = FitMode::Cover;
            item.opacity = 0.5;
            scene.items.push(item);
        }
        let collection = SceneCollection::of(scene);
        collection.save(&path).unwrap();
        assert_eq!(SceneCollection::load(&path).unwrap(), collection);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"rotation\": 90"), "{text}");
        assert!(text.contains("\"type\": \"discord_stream\""), "{text}");
    }

    #[test]
    fn short_items_get_defaults() {
        let item: SceneItem = serde_json::from_str(
            r##"{"id":"a","source":{"type":"color","color":"#ff0000"},"size":{"width":5,"height":6}}"##,
        )
        .unwrap();
        assert!(item.visible && !item.locked);
        assert_eq!((item.opacity, item.fit), (1.0, FitMode::Contain));
        assert!(serde_json::from_str::<Rotation>("45").is_err());
    }

    #[test]
    fn repairs_and_rejects() {
        let mut collection = SceneCollection {
            active: SceneId::new("gone"),
            ..SceneCollection::default()
        };
        let fixed = collection.clone().validated().unwrap();
        assert_eq!(fixed.active, fixed.scenes[0].id);
        collection.scenes[0].canvas.width = 0;
        assert!(collection.validated().is_err());
    }

    #[test]
    fn copied_items_get_their_own_ids() {
        let color = SourceSpec::Color {
            color: Rgb::new(255, 255, 255),
        };
        let item = SceneItem::new(color, 0.0, 0.0, 2.0, 2.0);
        let mut copy = item.clone();
        copy.position.x = 2.0;
        let scene = Scene::new("a").with_item(item.clone()).with_item(copy);
        let fixed = SceneCollection::of(scene).validated().unwrap();
        let items = &fixed.scenes[0].items;
        assert_eq!(items[0].id, item.id, "the first keeps its id");
        assert_ne!(items[0].id, items[1].id);
        assert_eq!(items[1].position.x, 2.0);
        assert_eq!(fixed.clone().validated().unwrap(), fixed);
    }

    #[test]
    fn finds_by_name_and_goes_around() {
        let mut collection = SceneCollection::of(Scene::new("One"));
        collection.scenes.push(Scene::new("Two"));
        assert_eq!(collection.find("two").unwrap().name, "Two");
        assert_eq!(collection.next().unwrap().name, "Two");
        collection.active = collection.scenes[1].id.clone();
        assert_eq!(collection.next().unwrap().name, "One");
        assert!(collection.find("three").is_none());
    }
}
