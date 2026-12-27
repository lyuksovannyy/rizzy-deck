//! How a recording is watched: the layout, what is shown, and how loud. Never part of a saved file.

use super::edit::Edit;
use super::mosaic::{Arrangement, Layout, LayoutMode, Placed, StageRect, StageSize, layout, ranks};
use super::take::Take;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Where the user put a video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomPlace {
    /// The id of the [`Tile`](super::Tile).
    pub tile: String,
    /// Where it is. The picture is fitted into this.
    pub rect: StageRect,
}

/// Where the user put the videos of a take.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomLayout {
    /// The stage on which that was. See [`Arrangement`].
    pub stage: StageSize,
    /// The videos from the bottom to the top.
    pub places: Vec<CustomPlace>,
}

impl CustomLayout {
    /// What is on the stage now, as the beginning of a change. `tiles` and `places` are those of
    /// [`arrange`]. Videos of `before` that are not shown keep their places.
    pub fn of(
        take: &Take,
        tiles: &[usize],
        places: &[Placed],
        stage: StageSize,
        before: Option<&Self>,
    ) -> Self {
        let now = places.iter().filter_map(|place| {
            let tile = take.tiles.get(*tiles.get(place.input)?)?;
            Some(CustomPlace {
                tile: tile.id.clone(),
                rect: place.rect,
            })
        });
        let now: Vec<_> = now.collect();
        let mut all = before.map_or_else(Vec::new, |before| before.hidden(&now, stage));
        all.extend(now);
        Self { stage, places: all }
    }

    /// What is on the stage now by [rank](ranks), as the custom layout for recordings without one of their
    /// own: the `usual_custom` of [`arrange`]. `tiles` and `places` are what that takes and gives.
    pub fn by_rank(
        take: &Take,
        tiles: &[usize],
        places: &[Placed],
        stage: StageSize,
    ) -> Arrangement {
        let ranks = ranks(&sizes_of(take, tiles, &Edit::default()));
        let places = places.iter().filter_map(|place| {
            Some(Placed {
                input: ranks.iter().position(|input| *input == place.input)?,
                rect: place.rect,
            })
        });
        Arrangement {
            stage,
            places: places.collect(),
        }
    }

    /// The places of what is not in `shown`, on another stage.
    fn hidden(&self, shown: &[CustomPlace], stage: StageSize) -> Vec<CustomPlace> {
        let places = self.places.iter().enumerate().map(|(input, place)| Placed {
            input,
            rect: place.rect,
        });
        let all = Arrangement {
            stage: self.stage,
            places: places.collect(),
        };
        let all = all.on(stage).into_iter().map(|place| CustomPlace {
            tile: self.places[place.input].tile.clone(),
            rect: place.rect,
        });
        all.filter(|old| shown.iter().all(|new| new.tile != old.tile))
            .collect()
    }
}

/// How one video or sound is watched.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackView {
    /// Whether it is shown or heard; `None` as the kind of the take has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_shown: Option<bool>,
    /// Louder or softer, in decibels from [`SILENT_DB`](super::SILENT_DB) to
    /// [`MAX_DB`](super::MAX_DB). It is added to the volume of the edit.
    pub volume_db: f32,
    /// Silent for now, with its volume kept.
    pub is_muted: bool,
}

/// What the user chose for watching a take, and for all its versions. Saved beside it as
/// [`VIEW_FILE`](super::VIEW_FILE).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TakeView {
    /// The version of this format.
    pub schema: u32,
    /// The layout; `None` for that of the settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layout: Option<LayoutMode>,
    /// The custom layout, also while another one is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom: Option<CustomLayout>,
    /// By the id of the video or sound; only what was changed.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tracks: BTreeMap<String, TrackView>,
}

impl TakeView {
    /// The version of the format that is written now.
    pub const SCHEMA: u32 = 1;

    /// The choices for a video or sound.
    pub fn track(&self, id: &str) -> TrackView {
        self.tracks.get(id).copied().unwrap_or_default()
    }

    /// Whether a video or sound is shown or heard, where `is_on` is what holds without a choice.
    pub fn is_shown(&self, id: &str, is_on: bool) -> bool {
        self.track(id).is_shown.unwrap_or(is_on)
    }

    /// Switches to the custom layout. If neither the take nor the settings, with `usual_custom`, have one, it
    /// starts with what is on the stage now, so that nothing moves until the user moves it. `tiles` and
    /// `places` are what [`arrange`] took and gave.
    pub fn pick_custom(
        &mut self,
        usual_custom: Option<&Arrangement>,
        take: &Take,
        tiles: &[usize],
        places: &[Placed],
        stage: StageSize,
    ) {
        self.layout = Some(LayoutMode::Custom);
        if self.custom.is_none() && usual_custom.is_none() {
            self.custom = Some(CustomLayout::of(take, tiles, places, stage, None));
        }
    }

    /// Changes the choices for a video or sound. What is as at first is not kept.
    pub fn change_track(&mut self, id: &str, change: impl FnOnce(&mut TrackView)) {
        let mut track = self.track(id);
        change(&mut track);
        if track == TrackView::default() {
            self.tracks.remove(id);
        } else {
            self.tracks.insert(id.to_owned(), track);
        }
    }
}

impl Default for TakeView {
    fn default() -> Self {
        Self {
            schema: Self::SCHEMA,
            layout: None,
            custom: None,
            tracks: BTreeMap::new(),
        }
    }
}

fn sizes_of(take: &Take, tiles: &[usize], edit: &Edit) -> Vec<(u32, u32)> {
    let sizes = tiles
        .iter()
        .map(|index| take.tiles.get(*index)?.size_with(edit));
    sizes.map(|size| size.unwrap_or((1280, 720))).collect()
}

/// Places the videos `tiles` of a take on the stage, as the user has it: with the layout of the take, or
/// else with `usual`, that of the settings. [`Placed::input`] is a place in `tiles`.
///
/// A custom layout is the one of the take, or else `usual_custom`, in which [`Placed::input`] is a
/// [rank](ranks). Without either it is a spiral, which the user then changes. A single video fills the stage
/// unless the take itself has a custom layout: its place among others means nothing here.
///
/// A video of unknown size counts as 16:9.
pub fn arrange(
    take: &Take,
    tiles: &[usize],
    view: &TakeView,
    usual: LayoutMode,
    usual_custom: Option<&Arrangement>,
    stage: StageSize,
) -> Vec<Placed> {
    arrange_edited(
        take,
        tiles,
        view,
        (usual, usual_custom),
        &Edit::default(),
        stage,
    )
}

/// The same for videos that are cropped by an edit: they are laid out by what is left of them.
pub fn arrange_edited(
    take: &Take,
    tiles: &[usize],
    view: &TakeView,
    (usual, usual_custom): (LayoutMode, Option<&Arrangement>),
    edit: &Edit,
    stage: StageSize,
) -> Vec<Placed> {
    let sizes = sizes_of(take, tiles, edit);
    let custom = || {
        if let Some(own) = &view.custom {
            let input_of = |id: &str| {
                let is_it =
                    |index: &usize| take.tiles.get(*index).is_some_and(|tile| tile.id == id);
                tiles.iter().position(is_it)
            };
            let places = own.places.iter().filter_map(|place| {
                Some(Placed {
                    input: input_of(&place.tile)?,
                    rect: place.rect,
                })
            });
            return Some(Arrangement {
                stage: own.stage,
                places: places.collect(),
            });
        }
        let usual = usual_custom.filter(|_| tiles.len() > 1)?;
        let ranks = ranks(&sizes);
        let places = usual.places.iter().filter_map(|place| {
            Some(Placed {
                input: *ranks.get(place.input)?,
                rect: place.rect,
            })
        });
        Some(Arrangement {
            stage: usual.stage,
            places: places.collect(),
        })
    };
    let arrangement;
    let how = match view.layout.unwrap_or(usual) {
        LayoutMode::Spiral => Layout::Spiral,
        LayoutMode::Rows => Layout::Rows,
        LayoutMode::Grid => Layout::Grid,
        LayoutMode::SideBySide => Layout::SideBySide,
        LayoutMode::Custom => match custom() {
            Some(found) => {
                arrangement = found;
                Layout::Custom(&arrangement)
            }
            None => Layout::Spiral,
        },
    };
    layout(&how, &sizes, stage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::takes::fake::take;

    const STAGE: StageSize = StageSize::new(1000.0, 500.0);

    #[test]
    fn a_custom_layout_goes_by_id_and_that_of_the_settings_by_rank() {
        let take = take(&[(1280, 720), (3440, 1440), (1920, 1080)], 0);
        let left = StageRect::new(0.0, 0.0, 400.0, 500.0);
        let right = StageRect::new(500.0, 0.0, 400.0, 500.0);
        let usual = Arrangement {
            stage: STAGE,
            places: vec![
                Placed {
                    input: 0,
                    rect: left,
                },
                Placed {
                    input: 1,
                    rect: right,
                },
            ],
        };
        let mut view = TakeView {
            layout: Some(LayoutMode::Custom),
            ..TakeView::default()
        };
        let of = |view: &TakeView, tiles: &[usize]| {
            let placed = arrange(&take, tiles, view, LayoutMode::Grid, Some(&usual), STAGE);
            let rects = placed
                .into_iter()
                .map(|place| (tiles[place.input], place.rect));
            rects.collect::<Vec<_>>()
        };
        // The biggest is the second, then the third. The first has no place yet.
        let all = of(&view, &[0, 1, 2]);
        assert_eq!(all[..2], [(1, left), (2, right)]);
        assert_eq!(all[2].0, 0);
        // One alone fills the stage.
        let whole = StageRect::new(0.0, 0.0, STAGE.width, STAGE.height);
        let (tile, rect) = of(&view, &[2])[0];
        let wanted = whole.fitted((1920, 1080));
        assert!(
            tile == 2 && (rect.width - wanted.width).abs() < 0.01,
            "{rect:?}"
        );

        // The user moves the third, while the second is hidden, and looks at all again.
        let before = CustomLayout {
            stage: StageSize::new(2000.0, 1000.0),
            places: vec![CustomPlace {
                tile: "Screen 2".into(),
                rect: StageRect::new(0.0, 0.0, 800.0, 1000.0),
            }],
        };
        let mut places = arrange(&take, &[0, 2], &view, LayoutMode::Grid, None, STAGE);
        let moved = places.iter_mut().find(|place| place.input == 1).unwrap();
        moved.rect = right;
        view.custom = Some(CustomLayout::of(
            &take,
            &[0, 2],
            &places,
            STAGE,
            Some(&before),
        ));
        let own = view.custom.as_ref().map(|own| own.places.len());
        assert_eq!((of(&view, &[2]), own), (vec![(2, right)], Some(3)));
        let all = of(&view, &[0, 1, 2]);
        assert_eq!(all[0], (1, left));
        assert!(all.contains(&(2, right)));

        // Without anything stored, it is the spiral.
        view.custom = None;
        let nothing = arrange(&take, &[0, 1], &view, LayoutMode::Grid, None, STAGE);
        view.layout = Some(LayoutMode::Spiral);
        let spiral = arrange(&take, &[0, 1], &view, LayoutMode::Grid, None, STAGE);
        assert_eq!(nothing, spiral);
    }

    /// But for rounding.
    fn assert_same(a: &[Placed], b: &[Placed]) {
        assert_eq!(a.len(), b.len());
        for (a, b) in a.iter().zip(b) {
            let sides = |place: &Placed| {
                let StageRect {
                    x,
                    y,
                    width,
                    height,
                } = place.rect;
                [x, y, width, height]
            };
            let mut sides = sides(a).into_iter().zip(sides(b));
            let is_near = sides.all(|(a, b)| (a - b).abs() < 0.001);
            assert!(a.input == b.input && is_near, "{a:?} is not {b:?}");
        }
    }

    #[test]
    fn a_custom_layout_starts_with_what_is_seen() {
        let take = take(&[(1280, 720), (3440, 1440), (1920, 1080)], 0);
        let tiles = [0, 1, 2];
        let mut view = TakeView::default();
        let rows = arrange(&take, &tiles, &view, LayoutMode::Rows, None, STAGE);
        view.pick_custom(None, &take, &tiles, &rows, STAGE);
        let now = arrange(&take, &tiles, &view, LayoutMode::Rows, None, STAGE);
        assert_same(&now, &rows);

        // As the usual one, it is the same for a recording in another order.
        let usual = CustomLayout::by_rank(&take, &tiles, &rows, STAGE);
        let ranks: Vec<_> = usual.places.iter().map(|place| place.input).collect();
        assert_eq!(ranks, [0, 1, 2]);
        let mut fresh = TakeView::default();
        fresh.pick_custom(Some(&usual), &take, &tiles, &[], STAGE);
        assert_eq!(fresh.custom, None);
        let other = super::super::fake::take(&[(1920, 1080), (1280, 720), (3440, 1440)], 0);
        let placed = arrange(
            &other,
            &tiles,
            &fresh,
            LayoutMode::Grid,
            Some(&usual),
            STAGE,
        );
        let inputs: Vec<_> = placed.iter().map(|place| place.input).collect();
        assert_eq!(inputs, [2, 0, 1]);
        for (place, row) in placed.iter().zip(&rows) {
            let input = row.input;
            assert_same(&[Placed { input, ..*place }], &[*row]);
        }
    }

    #[test]
    fn a_cropped_video_is_laid_out_by_what_is_left() {
        let take = super::super::fake::take(&[(1920, 1080), (1280, 720)], 0);
        let mut edit = Edit::default();
        edit.change_track(&take.tiles[0].id, |track| track.crop.left = 0.75);
        assert_eq!(take.tiles[0].size_with(&edit), Some((480, 1080)));
        assert_eq!(take.tiles[1].size_with(&edit), Some((1280, 720)));
        let how = (LayoutMode::SideBySide, None);
        let places = arrange_edited(&take, &[0, 1], &TakeView::default(), how, &edit, STAGE);
        let cropped = places.iter().find(|place| place.input == 0).unwrap().rect;
        assert!((cropped.width / cropped.height - 480.0 / 1080.0).abs() < 0.01);
    }

    #[test]
    fn only_what_was_changed_is_kept() {
        let mut view = TakeView::default();
        view.change_track("Game", |track| track.is_muted = true);
        assert!(view.track("Game").is_muted && !view.track("Music").is_muted);
        view.change_track("Game", |track| track.is_muted = false);
        assert_eq!(view, TakeView::default());
        assert_eq!(serde_json::to_string(&view).unwrap(), r#"{"schema":1}"#);
        // A file by hand may leave everything out.
        let read: TakeView = serde_json::from_str(r#"{"layout": "side_by_side"}"#).unwrap();
        assert_eq!(read.layout, Some(LayoutMode::SideBySide));
        assert_eq!(read.schema, TakeView::SCHEMA);
    }
}
