//! Drawing SVG files.
//!
//! A drawing may come from anybody, and is drawn already when it is beside the file that somebody opened. So it gets
//! nothing but itself: no other file, no address, and no more memory than any other picture. The toolkit of the
//! application has such a drawer too, but that one opens whatever a drawing names, also a device that never ends.

use crate::kind::{self, Reader};
use crate::levels::Levels;
use crate::picture::{MOST_DECODED, PictureError, check_size, size_of};
use image::RgbaImage;
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::fontdb::{Database, Family, Query};
use resvg::usvg::{FontResolver, Group, ImageHrefResolver, ImageKind, Node, Options, Tree, filter};
use std::io::Cursor;
use std::sync::{Arc, LazyLock};

/// The least that a drawing is drawn with on its longer side, in pixels, so that it stays sharp when it is enlarged.
const LEAST: f32 = 4096.0;

/// The most of it.
const MOST: f32 = 8192.0;

/// The most that one of the pictures in a drawing may take, in bytes.
const MOST_OF_INNER: u64 = 128 << 20;

/// The fonts of the system, which are only looked for once a drawing has a text.
static FONTS: LazyLock<Arc<Database>> = LazyLock::new(|| {
    let mut fonts = Database::new();
    fonts.load_system_fonts();
    Arc::new(fonts)
});

/// Draws the contents of a file.
pub(crate) fn draw(data: &[u8]) -> Result<Levels, PictureError> {
    let damaged = |why: String| PictureError::Damaged(why);
    let text = std::str::from_utf8(data).map_err(|error| damaged(error.to_string()))?;
    let tree = Tree::from_str(text, &options()).map_err(|error| damaged(error.to_string()))?;
    let (width, height) = (tree.size().width(), tree.size().height());
    // The size at which it is shown at 100 %.
    let own = (MOST / width.max(height)).min(1.0);
    let scale = (LEAST / width.max(height)).max(own);
    // What is seen through something else is drawn on a picture of its own, and all of them are there together.
    let pictures = 1 + layers(tree.root());
    let bytes = f64::from(width * scale) * f64::from(height * scale) * 4.0 * pictures as f64;
    let scale = scale * (MOST_DECODED as f64 / bytes).sqrt().min(1.0) as f32;
    let side = |side: f32, scale: f32| ((side * scale) as u32).max(1);
    let size = (side(width, scale), side(height, scale));
    let mut drawn = Pixmap::new(size.0, size.1).ok_or_else(|| damaged("it has no size".into()))?;
    let scaled = Transform::from_scale(size.0 as f32 / width, size.1 as f32 / height);
    resvg::render(&tree, scaled, &mut drawn.as_mut());
    // It has as many pixels as it says.
    let pixels = RgbaImage::from_raw(size.0, size.1, drawn.take_demultiplied());
    let mut levels = Levels::cut(pixels.unwrap_or_default());
    levels.size = (side(width, own), side(height, own));
    Ok(levels)
}

fn options() -> Options<'static> {
    let choose = FontResolver::default_font_selector();
    let inner = ImageHrefResolver::default_data_resolver();
    Options {
        image_href_resolver: ImageHrefResolver {
            resolve_data: Box::new(move |mime, data, options| {
                may_be_drawn(&data).then(|| inner(mime, data, options))?
            }),
            // What names a file or an address is left out.
            resolve_string: Box::new(|_, _| None::<ImageKind>),
        },
        font_resolver: FontResolver {
            select_font: Box::new(move |font, fonts| {
                if fonts.is_empty() {
                    *fonts = FONTS.clone();
                }
                choose(font, fonts).or_else(|| {
                    let plain = Query {
                        families: &[Family::SansSerif],
                        ..Query::default()
                    };
                    let plain = fonts.query(&plain);
                    plain.or_else(|| fonts.faces().next().map(|face| face.id))
                })
            }),
            select_fallback: FontResolver::default_fallback_selector(),
        },
        ..Options::default()
    }
}

/// Whether a picture inside of a drawing is small enough. A packed drawing is none that is known.
fn may_be_drawn(data: &[u8]) -> bool {
    let Some(found) = kind::by_content(&data[..data.len().min(kind::HEAD)]) else {
        return false;
    };
    match found.reader {
        Reader::Drawing => true,
        Reader::Here(_) => size_of(Cursor::new(data), found)
            .is_some_and(|(width, height)| check_size(width, height, MOST_OF_INNER).is_ok()),
        Reader::Ffmpeg => false,
    }
}

/// How many pictures of the same size are needed at once to draw this, at most.
fn layers(group: &Group) -> usize {
    let filters = group.filters().iter();
    // Each step of a filter keeps its result, and one may be a picture.
    let steps = filters.map(|it| it.primitives().len() + of_filter(it));
    let own = usize::from(group.should_isolate()) + steps.sum::<usize>();
    let clip = std::iter::successors(group.clip_path(), |clip| clip.clip_path());
    let clips = clip.map(|clip| 1 + layers(clip.root())).sum::<usize>();
    let mask = std::iter::successors(group.mask(), |mask| mask.mask());
    let masks = mask.map(|mask| 1 + layers(mask.root())).sum::<usize>();
    let children = group.children().iter().map(|node| match node {
        Node::Group(group) => layers(group),
        Node::Image(image) => match image.kind() {
            ImageKind::SVG(tree) => 1 + layers(tree.root()),
            _ => 0,
        },
        Node::Path(_) | Node::Text(_) => 0,
    });
    own + clips.max(masks).max(children.max().unwrap_or(0))
}

/// The most that a picture in one of the steps of a filter needs.
fn of_filter(filter: &filter::Filter) -> usize {
    let steps = filter.primitives().iter().map(|step| match step.kind() {
        filter::Kind::Image(image) => layers(image.root()),
        _ => 0,
    });
    steps.max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::levels::Turn;
    use crate::picture::tests::{encoded, memory};
    use crate::picture::{Opened, open};
    use image::{ImageFormat, Rgba};
    use std::path::Path;

    fn drawn(inside: &str) -> Levels {
        let head = "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"";
        let whole = format!("{head} width=\"40\" height=\"20\">{inside}</svg>");
        draw(whole.as_bytes()).unwrap()
    }

    /// The color at a place, in the units of the drawing.
    fn color(levels: &Levels, x: u32, y: u32) -> [u8; 4] {
        let whole = levels.whole(|pixels| pixels);
        let scale = whole.width() / 40;
        whole.get_pixel(x * scale, y * scale).0
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const NOTHING: [u8; 4] = [0; 4];

    #[test]
    fn shapes_are_sharp_and_have_their_size() {
        let shapes = drawn(
            "<rect width=\"20\" height=\"20\" fill=\"red\"/>\
             <rect x=\"20\" width=\"20\" height=\"20\" fill=\"blue\" opacity=\"0.5\"/>",
        );
        assert_eq!(shapes.size, (40, 20));
        assert_eq!(shapes.levels[0].size, (4096, 2048));
        assert_eq!(color(&shapes, 5, 5), RED);
        let [red, green, blue, alpha] = color(&shapes, 30, 5);
        assert_eq!((red, green, blue), (0, 0, 255));
        assert!((126..=129).contains(&alpha), "{alpha}");
        let source =
            memory(*b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"20\"/>");
        let Ok(Opened::Still(turned)) = open(&source, Turn::quarters(1)) else {
            panic!("a picture");
        };
        assert_eq!(turned.size, (20, 40));
    }

    #[test]
    fn a_text_is_drawn_with_a_font_of_the_system() {
        if FONTS.is_empty() {
            return;
        }
        for font in ["sans-serif", "a font that nobody has"] {
            let text = format!("<text y=\"18\" font-size=\"20\" font-family=\"{font}\">MMM</text>");
            let text = drawn(&text);
            let whole = text.levels.last().unwrap();
            let is_seen = |pixels: &Vec<u8>| pixels.as_chunks::<4>().0.iter().any(|it| it[3] > 0);
            assert!(
                whole.pieces.iter().any(|piece| is_seen(&piece.pixels)),
                "{font}"
            );
        }
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        encoded(
            RgbaImage::from_pixel(width, height, Rgba(RED)),
            ImageFormat::Png,
        )
    }

    /// The contents of a file as an address that has them all.
    fn inline(mime: &str, data: &[u8]) -> String {
        let data: String = data.iter().map(|byte| format!("%{byte:02x}")).collect();
        format!("data:{mime},{data}")
    }

    #[test]
    fn no_other_file_is_opened() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("a.png");
        std::fs::write(&file, png(8, 4)).unwrap();
        let named = |file: &Path| file.to_str().unwrap().to_owned();
        let mut names = vec![named(&file), format!("file://{}", named(&file))];
        if cfg!(unix) {
            // It has no end.
            names.push("/dev/zero".to_owned());
        }
        for name in &names {
            for attribute in ["href", "xlink:href"] {
                let picture = format!("<image {attribute}=\"{name}\" width=\"40\" height=\"20\"/>");
                assert_eq!(color(&drawn(&picture), 5, 5), NOTHING, "{picture}");
            }
        }
        // A step of a filter, and a drawing in the drawing.
        let filter = |href: &str| {
            format!(
                "<filter id=\"f\"><feImage href=\"{href}\"/></filter>\
                 <rect width=\"40\" height=\"20\" fill=\"lime\" filter=\"url(#f)\"/>"
            )
        };
        assert_eq!(color(&drawn(&filter(&names[0])), 5, 5), NOTHING);
        let inside = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"40\" height=\"20\">\
             <image href=\"{}\" width=\"40\" height=\"20\"/></svg>",
            names[0]
        );
        let inside = inline("image/svg+xml", inside.as_bytes());
        let picture = format!("<image href=\"{inside}\" width=\"40\" height=\"20\"/>");
        assert_eq!(color(&drawn(&picture), 5, 5), NOTHING);
    }

    #[test]
    fn pictures_inside_are_drawn_unless_they_are_huge() {
        let picture = |data: &[u8]| {
            let href = inline("image/png", data);
            drawn(&format!(
                "<image href=\"{href}\" width=\"40\" height=\"20\"/>"
            ))
        };
        assert_eq!(color(&picture(&png(8, 4)), 5, 5), RED);
        // Only its header matters.
        assert!(may_be_drawn(&png(8, 4)));
        let mut huge = encoded(RgbaImage::new(8, 4), ImageFormat::Bmp);
        assert!(may_be_drawn(&huge));
        huge[18..22].copy_from_slice(&30_000_u32.to_le_bytes());
        huge[22..26].copy_from_slice(&30_000_u32.to_le_bytes());
        assert!(!may_be_drawn(&huge));
        // Packed, it may be of any length.
        assert!(!may_be_drawn(b"\x1f\x8b\x08\0\0\0\0\0\0\x03"));
    }

    #[test]
    fn many_layers_are_drawn_smaller() {
        let nested = |depth: usize| {
            let (begin, end) = ("<g opacity=\"0.99\">".repeat(depth), "</g>".repeat(depth));
            drawn(&format!(
                "{begin}<rect width=\"40\" height=\"20\" fill=\"red\"/><circle r=\"3\"/>{end}"
            ))
        };
        assert_eq!(nested(3).levels[0].size, (4096, 2048));
        let deep = nested(200);
        let (width, height) = deep.levels[0].size;
        let bytes = u64::from(width) * u64::from(height) * 4;
        assert!(bytes * 200 <= MOST_DECODED, "{width} x {height}");
        assert!(width > 1000);
        assert_eq!(deep.size, (40, 20));
        let filter = "<feGaussianBlur stdDeviation=\"1\"/>".repeat(100);
        let filtered = drawn(&format!(
            "<filter id=\"f\">{filter}</filter><rect width=\"40\" height=\"20\" filter=\"url(#f)\"/>"
        ));
        assert!(filtered.levels[0].size.0 < 2000);
    }

    #[test]
    fn what_is_wrong_is_not_in_the_message_of_the_error() {
        let error = draw(b"<svg><private-name></svg>").unwrap_err();
        assert!(!error.to_string().contains("private"), "{error}");
        assert!(matches!(error, PictureError::Damaged(why) if !why.is_empty()));
        assert!(draw(b"<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"0\"/>").is_err());
        assert!(draw(b"\xff\xfe").is_err());
    }
}
