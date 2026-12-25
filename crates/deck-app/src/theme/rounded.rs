//! Rounded rectangles in whole pixels: what the compositor blurs behind a window, and where the
//! shadow of the window ends. A pixel belongs to the shape if its center does.

/// Radii of the corners: upper left, upper right, lower left, lower right.
#[cfg(any(target_os = "linux", test))]
pub type Radii = [i32; 4];

/// Rows of one height that a corner cuts equally deep into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Step {
    /// The first row, counted from the edge the corner is at.
    pub row: i32,
    /// How many rows there are.
    pub rows: i32,
    /// How many pixels of each row are outside the arc. Never 0.
    pub cut: i32,
}

/// How many pixels of a row are outside the arc of a corner.
fn cut(radius: i32, row: i32) -> i32 {
    if row >= radius {
        return 0;
    }
    let radius = f64::from(radius);
    let up = radius - (f64::from(row) + 0.5);
    let across = (radius * radius - up * up).sqrt();
    // The first pixel whose center is not left of the arc.
    (radius - across - 0.5).ceil().max(0.0) as i32
}

/// What a corner takes away from the rectangle, from the edge inward.
pub fn corner_steps(radius: i32) -> Vec<Step> {
    let mut steps: Vec<Step> = Vec::new();
    for row in 0..radius {
        let cut = cut(radius, row);
        match steps.last_mut() {
            _ if cut == 0 => break,
            Some(last) if last.cut == cut => last.rows += 1,
            _ => steps.push(Step { row, rows: 1, cut }),
        }
    }
    steps
}

/// The rectangles, as x, y, width and height, that make up a rounded rectangle of this size at the
/// origin. They do not overlap.
#[cfg(any(target_os = "linux", test))]
pub fn rectangles(width: i32, height: i32, radii: Radii) -> Vec<[i32; 4]> {
    let mut made: Vec<[i32; 4]> = Vec::new();
    if width <= 0 || height <= 0 {
        return made;
    }
    let most = (width / 2).min(height / 2);
    let [upper_left, upper_right, lower_left, lower_right] =
        radii.map(|radius| radius.clamp(0, most));
    let upper = upper_left.max(upper_right);
    let lower = lower_left.max(lower_right);
    let mut add = |y: i32, rows: i32, left: i32, right: i32| {
        let wide = width - left - right;
        if wide <= 0 || rows <= 0 {
            return;
        }
        match made.last_mut() {
            Some([x, top, last, high]) if *x == left && *last == wide && *top + *high == y => {
                *high += rows;
            }
            _ => made.push([left, y, wide, rows]),
        }
    };
    for row in 0..upper {
        add(row, 1, cut(upper_left, row), cut(upper_right, row));
    }
    add(upper, height - upper - lower, 0, 0);
    for row in (0..lower).rev() {
        let (left, right) = (cut(lower_left, row), cut(lower_right, row));
        add(height - row - 1, 1, left, right);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a point is inside the shape, computed another way: from the distance to the center
    /// of the nearest corner's circle.
    fn is_inside(x: f64, y: f64, width: i32, height: i32, radii: Radii) -> bool {
        let (width, height) = (f64::from(width), f64::from(height));
        let (is_right, is_lower) = (x > width / 2.0, y > height / 2.0);
        let radius = f64::from(radii[usize::from(is_right) + 2 * usize::from(is_lower)]);
        let from_side = if is_right { width - x } else { x };
        let from_end = if is_lower { height - y } else { y };
        if from_side < 0.0 || from_end < 0.0 {
            return false;
        }
        from_side >= radius
            || from_end >= radius
            || (radius - from_side).hypot(radius - from_end) <= radius
    }

    fn covered(width: i32, height: i32, radii: Radii) -> Vec<u8> {
        let mut times = vec![0; (width * height) as usize];
        for [x, y, wide, high] in rectangles(width, height, radii) {
            assert!(x >= 0 && y >= 0 && x + wide <= width && y + high <= height);
            for row in y..y + high {
                for column in x..x + wide {
                    times[(row * width + column) as usize] += 1;
                }
            }
        }
        times
    }

    #[test]
    fn covers_the_pixels_inside_once_and_no_others() {
        // The window's radius of 12, and what it is at the scales 1.25, 1.5 and 2.
        let sizes = [(100, 70), (101, 71), (48, 48), (300, 49)];
        for radius in [0, 1, 5, 8, 12, 15, 18, 24] {
            for (width, height) in sizes {
                for radii in [
                    [radius; 4],
                    // Tiled to the top, and to the left.
                    [0, 0, radius, radius],
                    [0, radius, 0, radius],
                ] {
                    let times = covered(width, height, radii);
                    for y in 0..height {
                        for x in 0..width {
                            let center = (f64::from(x) + 0.5, f64::from(y) + 0.5);
                            let inside = is_inside(center.0, center.1, width, height, radii);
                            let times = times[(y * width + x) as usize];
                            assert_eq!(
                                times,
                                u8::from(inside),
                                "({x}, {y}) of {width}x{height} with {radii:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// The compositor scales the region, whose numbers are whole logical pixels. What that leaves
    /// between the region and the arc must be less than such a pixel at every scale.
    #[test]
    fn stays_within_a_logical_pixel_of_the_arc_at_every_scale() {
        let (width, height, radii) = (120, 90, [12; 4]);
        let times = covered(width, height, radii);
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            let end = |length: i32| (f64::from(length) * scale) as i32;
            for y in 0..end(height) {
                for x in 0..end(width) {
                    let at = |pixel: i32| (f64::from(pixel) + 0.5) / scale;
                    let (x, y) = (at(x), at(y));
                    let is_blurred = times[(y as i32 * width + x as i32) as usize] == 1;
                    let near = |away: f64| {
                        let towards = |at: f64, middle: f64| at + away * (middle - at).signum();
                        let (x, y) = (
                            towards(x, f64::from(width) / 2.0),
                            towards(y, f64::from(height) / 2.0),
                        );
                        is_inside(x, y, width, height, radii)
                    };
                    if is_blurred {
                        assert!(near(0.75), "({x}, {y}) at {scale} is outside the arc");
                    } else {
                        assert!(!near(-0.75), "({x}, {y}) at {scale} is inside the arc");
                    }
                }
            }
        }
    }

    #[test]
    fn follows_the_size_and_survives_odd_ones() {
        assert_eq!(rectangles(100, 50, [0; 4]), [[0, 0, 100, 50]]);
        assert_eq!(rectangles(0, 50, [12; 4]), Vec::<[i32; 4]>::new());
        assert_eq!(rectangles(-3, 50, [12; 4]), Vec::<[i32; 4]>::new());
        let area = |width, height, radius| -> i32 {
            let made = rectangles(width, height, [radius; 4]);
            made.iter().map(|[_, _, wide, high]| wide * high).sum()
        };
        // The corners stay the same while the window grows.
        assert_eq!(100 * 50 - area(100, 50, 12), 700 * 400 - area(700, 400, 12));
        // Too small for its corners: a circle at most.
        assert!(area(10, 10, 12) > 60 && area(10, 10, 12) < 100);
    }

    #[test]
    fn a_corner_and_the_region_agree() {
        for radius in [0, 5, 12, 18, 24] {
            let outside: i32 = corner_steps(radius)
                .iter()
                .map(|step| step.rows * step.cut)
                .sum();
            let region: i32 = rectangles(100, 100, [radius; 4])
                .iter()
                .map(|[_, _, wide, high]| wide * high)
                .sum();
            assert_eq!(4 * outside, 100 * 100 - region);
        }
        let steps = corner_steps(12);
        assert_eq!(
            steps[0],
            Step {
                row: 0,
                rows: 1,
                cut: 9
            }
        );
        assert!(
            steps
                .windows(2)
                .all(|two| two[1].cut < two[0].cut && two[1].row == two[0].row + two[0].rows)
        );
    }
}
