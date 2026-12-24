//! Reads the pointer from PipeWire buffer metadata (`struct spa_meta_cursor`).
//!
//! The metadata comes from another process, so every offset and size is checked against the number
//! of bytes there are.

use crate::convert::{CursorImage, Layout, RawImage, to_bgra};
use crate::source::Size;

/// `sizeof(struct spa_meta_cursor)`.
pub(super) const CURSOR_LEN: usize = 28;
/// `sizeof(struct spa_meta_bitmap)`.
pub(super) const BITMAP_LEN: usize = 20;

/// The pointer as last reported.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Cursor {
    visible: bool,
    position: (i32, i32),
    image: CursorImage,
}

impl Cursor {
    /// Takes in the metadata of a buffer. `layout_of` maps SPA video formats. Returns whether the
    /// pointer looks different now.
    pub(super) fn update(
        &mut self,
        meta: &[u8],
        layout_of: impl Fn(u32) -> Option<Layout>,
    ) -> bool {
        let Some([id, _flags, x, y, hot_x, hot_y, bitmap_offset]) = words(meta, 0) else {
            return false;
        };
        // An id of 0 means that the pointer is not over the source, or hidden.
        let visible = id != 0;
        let mut changed = visible != self.visible;
        self.visible = visible;
        if !visible {
            return changed;
        }
        let position = (x as i32, y as i32);
        changed |= position != self.position;
        self.position = position;
        if (bitmap_offset as usize) < CURSOR_LEN {
            return changed; // The image is the one from before.
        }
        let bitmap = bitmap_offset as usize;
        let Some([format, width, height, stride, offset]) = words(meta, bitmap) else {
            return changed;
        };
        if format == 0 {
            return changed;
        }
        let size = Size::new(width, height);
        let mut image = CursorImage {
            hotspot: (hot_x as i32, hot_y as i32),
            ..CursorImage::default()
        };
        // No pixels means an invisible pointer.
        if offset as usize >= BITMAP_LEN && size.pixels() > 0 {
            let start = bitmap.saturating_add(offset as usize);
            let (Some(data), Some(layout)) = (meta.get(start..), layout_of(format)) else {
                return changed;
            };
            let raw = RawImage::with_stride(data, size, stride as usize, layout);
            match to_bgra(&raw, None, &mut image.pixels) {
                Ok(size) => image.size = size,
                Err(error) => {
                    log::debug!("damaged pointer image: {error}");
                    return changed;
                }
            }
        }
        self.image = image;
        true
    }

    pub(super) fn draw(&self, pixels: &mut [u8], size: Size) {
        if self.visible {
            self.image.draw(pixels, size, self.position);
        }
    }
}

/// `N` native-endian words at an offset.
fn words<const N: usize>(bytes: &[u8], offset: usize) -> Option<[u32; N]> {
    let bytes = bytes.get(offset..)?.as_chunks::<4>().0.get(..N)?;
    let mut words = [0; N];
    for (word, bytes) in words.iter_mut().zip(bytes) {
        *word = u32::from_ne_bytes(*bytes);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(words: &[i32], pixels: &[u8]) -> Vec<u8> {
        let mut bytes: Vec<u8> = words.iter().flat_map(|word| word.to_ne_bytes()).collect();
        bytes.extend(pixels);
        bytes
    }

    fn layout(format: u32) -> Option<Layout> {
        (format == 11).then_some(Layout::Rgba)
    }

    #[test]
    fn a_pointer_appears_moves_and_hides() {
        let mut cursor = Cursor::default();
        // Two rows of one red pixel with a stride of 8.
        let pixels = [255, 0, 0, 255, 9, 9, 9, 9, 255, 0, 0, 255];
        let first = meta(&[1, 0, 1, 0, 0, 0, 28, 11, 1, 2, 8, 20], &pixels);
        assert!(cursor.update(&first, layout));
        assert!(!cursor.update(&meta(&[1, 0, 1, 0, 0, 0, 0], &[]), layout));
        assert_eq!(cursor.image.size, Size::new(1, 2));
        let draw = |cursor: &Cursor| {
            let mut picture = vec![0; 2 * 2 * 4];
            cursor.draw(&mut picture, Size::new(2, 2));
            picture.chunks(4).map(|p| p[2]).collect::<Vec<_>>()
        };
        assert_eq!(draw(&cursor), [0, 255, 0, 255]);
        // Moving does not repeat the image.
        assert!(cursor.update(&meta(&[1, 0, 0, 1, 0, 0, 0], &[]), layout));
        assert_eq!(draw(&cursor), [0, 0, 255, 0]);
        assert!(cursor.update(&meta(&[0; 7], &[]), layout));
        assert_eq!(draw(&cursor), [0; 4]);
        assert!(!cursor.update(&meta(&[0; 7], &[]), layout));
        // An image without pixels hides it as well.
        assert!(cursor.update(&meta(&[1, 0, 0, 0, 0, 0, 28, 11, 0, 0, 0, 0], &[]), layout));
        assert_eq!(draw(&cursor), [0; 4]);
    }

    #[test]
    fn lies_about_sizes_are_not_believed() {
        for words in [
            vec![1, 0, 0, 0, 0, 0],
            vec![1, 0, 0, 0, 0, 0, 28],
            vec![1, 0, 0, 0, 0, 0, i32::MAX, 11, 1, 1, 4, 20],
            vec![1, 0, 0, 0, 0, 0, 28, 11, 1000, 1000, 4000, 20],
            vec![1, 0, 0, 0, 0, 0, 28, 11, -1, -1, -1, 20],
            vec![1, 0, 0, 0, 0, 0, 28, 11, 1, 1, 4, -1],
            vec![1, 0, 0, 0, 0, 0, 28, 99, 1, 1, 4, 20, 0],
        ] {
            let mut cursor = Cursor::default();
            cursor.update(&meta(&words, &[]), layout);
            assert_eq!(cursor.image, CursorImage::default(), "{words:?}");
        }
    }
}
