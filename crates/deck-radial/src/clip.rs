//! What a moving shape covers of the things that lie on it, to the pixel.
//!
//! A text that is readable on a tile is not on the highlight, so it needs another color there, and
//! only there: while the shape is on its way, its edge crosses texts. A renderer that can only clip
//! to rectangles draws such a text in pieces, and this module says in which ones.

use crate::cursor::{Shape, Stroke};
use crate::geometry::Point;

/// Into how many straight lines a curve is broken. The curves are an eighth of a turn at most, or
/// the corner of a tile.
const PIECES: u32 = 8;
/// How many edges a row can cross. The outline is at most a bent bar: this is twice of what that
/// needs.
const CROSSINGS: usize = 8;

/// A rectangle of whole pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cells {
    /// The left edge.
    pub left: i32,
    /// The top edge.
    pub top: i32,
    /// The right edge, which is not part of it.
    pub right: i32,
    /// The bottom edge, which is not part of it.
    pub bottom: i32,
}

/// An outline in the pixels of a window.
#[derive(Debug, Clone)]
pub struct Silhouette {
    points: Vec<Point>,
    /// The corners of the smallest rectangle around it.
    least: Point,
    most: Point,
}

/// The parts of a row that are inside, from left to right.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Row {
    edges: [i32; CROSSINGS],
    count: usize,
}

impl Silhouette {
    /// The outline of a shape, enlarged by `scale`, with the middle of the ring at `middle`.
    pub fn new(shape: &Shape, middle: Point, scale: f64) -> Self {
        let mut points: Vec<Point> = Vec::with_capacity(128);
        let mut last = Point::ZERO;
        shape.outline(|stroke| {
            let to = match stroke {
                Stroke::Move(to) | Stroke::Line(to) => {
                    points.push(to);
                    to
                }
                Stroke::Curve(first, second, to) => {
                    for piece in 1..=PIECES {
                        let t = f64::from(piece) / f64::from(PIECES);
                        let s = 1.0 - t;
                        points.push(
                            last * (s * s * s)
                                + first * (3.0 * s * s * t)
                                + second * (3.0 * s * t * t)
                                + to * (t * t * t),
                        );
                    }
                    to
                }
            };
            last = to;
        });
        let (mut least, mut most) = (
            Point::new(f64::MAX, f64::MAX),
            Point::new(f64::MIN, f64::MIN),
        );
        for point in &mut points {
            *point = middle + *point * scale;
            least = Point::new(least.x.min(point.x), least.y.min(point.y));
            most = Point::new(most.x.max(point.x), most.y.max(point.y));
        }
        Self {
            points,
            least,
            most,
        }
    }

    /// Whether some of `area` is covered.
    pub fn touches(&self, area: Cells) -> bool {
        self.is_near(area) && (area.top..area.bottom).any(|y| self.row(area, y).count > 0)
    }

    /// Whether some of `area` may be covered.
    fn is_near(&self, area: Cells) -> bool {
        self.least.x < f64::from(area.right)
            && self.most.x > f64::from(area.left)
            && self.least.y < f64::from(area.bottom)
            && self.most.y > f64::from(area.top)
    }

    /// Breaks `area` into rectangles that are inside or outside, and hands them out.
    pub fn split(&self, area: Cells, mut give: impl FnMut(Cells, bool)) {
        if area.left >= area.right || area.top >= area.bottom {
            return;
        }
        if !self.is_near(area) {
            give(area, false);
            return;
        }
        // Rows that look the same are one piece. That is most of them, as few are at the edge.
        let mut top = area.top;
        let mut row = self.row(area, top);
        for y in area.top + 1..=area.bottom {
            let next = (y < area.bottom).then(|| self.row(area, y));
            if next == Some(row) {
                continue;
            }
            let mut left = area.left;
            let mut is_inside = false;
            let ends = row.edges[..row.count].iter().copied();
            for right in ends.chain([area.right]) {
                if right > left {
                    let cells = Cells {
                        left,
                        top,
                        right,
                        bottom: y,
                    };
                    give(cells, is_inside);
                }
                (left, is_inside) = (right, !is_inside);
            }
            if let Some(next) = next {
                (row, top) = (next, y);
            }
        }
    }

    /// Where the middle of a row crosses the outline.
    fn row(&self, area: Cells, y: i32) -> Row {
        let y = f64::from(y) + 0.5;
        let mut edges = [f64::MAX; CROSSINGS];
        let mut count = 0;
        let ends = self.points.iter().cycle().skip(1);
        for (a, b) in self.points.iter().zip(ends) {
            if (a.y <= y) != (b.y <= y) && count < CROSSINGS {
                edges[count] = a.x + (b.x - a.x) * (y - a.y) / (b.y - a.y);
                count += 1;
            }
        }
        edges[..count].sort_unstable_by(f64::total_cmp);
        let (left, right) = (f64::from(area.left), f64::from(area.right));
        let mut row = Row {
            edges: [0; CROSSINGS],
            count: 0,
        };
        for pair in edges[..count].as_chunks::<2>().0 {
            let [from, to] = pair.map(|x| x.clamp(left, right).round() as i32);
            if from < to {
                row.edges[row.count..row.count + 2].copy_from_slice(&[from, to]);
                row.count += 2;
            }
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cursor::Stage;
    use crate::model::MAX_SLOTS;

    fn tile(slot: usize, slots: usize) -> Shape {
        let tint = [0.0, 1.0, 0.0, 1.0];
        let stage = Stage {
            slots,
            inner: 88.0,
            outer: 166.0,
            gap: 2.0,
            corner: 9.0,
            dot: 8.0,
            dot_tint: tint,
            blocked_tint: tint,
            tints: [tint; MAX_SLOTS],
        };
        Shape::tile(slot, &stage, tint)
    }

    const ALL: Cells = Cells {
        left: 0,
        top: 0,
        right: 400,
        bottom: 400,
    };

    fn silhouette(slot: usize, slots: usize) -> Silhouette {
        Silhouette::new(&tile(slot, slots), Point::new(200.0, 200.0), 1.0)
    }

    #[test]
    fn the_pieces_are_the_whole_area_and_nothing_twice() {
        for slots in [1, 2, 5, 9] {
            let mut seen = vec![0; 400 * 400];
            let mut inside = 0;
            silhouette(0, slots).split(ALL, |cells, is_inside| {
                for y in cells.top..cells.bottom {
                    for x in cells.left..cells.right {
                        seen[(y * 400 + x) as usize] += 1;
                        inside += i32::from(is_inside);
                        // The middle of the ring belongs to no tile, although one goes around it.
                        let far = f64::from(x - 200).hypot(f64::from(y - 200));
                        assert!(!is_inside || (85.0..169.0).contains(&far), "{far}");
                    }
                }
            });
            assert!(seen.iter().all(|count| *count == 1));
            let sector = 62_241.0 / slots as f64;
            let missing = sector - f64::from(inside);
            assert!((250.0..500.0).contains(&missing), "{slots} {missing}");
        }
    }

    #[test]
    fn what_is_on_one_side_is_one_piece() {
        let pieces = |silhouette: &Silhouette, area| {
            let mut pieces = Vec::new();
            silhouette.split(area, |cells, is_inside| pieces.push((cells, is_inside)));
            pieces
        };
        let around = |x: i32, y: i32| Cells {
            left: x - 20,
            top: y - 10,
            right: x + 20,
            bottom: y + 10,
        };
        let top = silhouette(0, 8);
        let on = around(200, 73);
        assert_eq!(pieces(&top, on), [(on, true)]);
        assert!(top.touches(on));
        // Next to a tile, although in the rectangle around it.
        assert!(!silhouette(1, 8).touches(around(330, 60)));
        let below = around(200, 327);
        assert_eq!(pieces(&top, below), [(below, false)]);
        // Across the straight side of a tile there are two pieces to a row.
        let side = pieces(&silhouette(0, 4), around(290, 110));
        assert!(side.len() > 20, "{side:?}");
        assert!(pieces(&top, Cells { right: 180, ..on }).is_empty());
    }
}
