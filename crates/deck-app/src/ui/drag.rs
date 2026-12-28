//! What the lists whose entries are dragged to another place have in common.

use super::ROW_INSET;
use crate::theme::{ActiveTokens as _, radius, text, u};
use gpui_kit::*;

/// What is at the pointer while an entry is on its way.
pub(crate) struct DragLabel {
    text: SharedString,
    grabbed: Point<Pixels>,
}

impl DragLabel {
    /// A label where the corner of the entry would be.
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            grabbed: Point::default(),
        }
    }

    /// Puts it beside the pointer, which took the entry at this place in it. For wide entries, whose
    /// corner is far away.
    pub fn beside(mut self, grabbed: Point<Pixels>) -> Self {
        self.grabbed = grabbed + point(px(12.0), px(4.0));
        self
    }
}

impl Render for DragLabel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = cx.tokens();
        let label = div()
            .px(u(ROW_INSET))
            .py(u(4.0))
            .rounded(px(radius::CONTROL))
            .bg(tokens.panel)
            .border_1()
            .border_color(tokens.outline)
            .text_size(u(text::BODY))
            .text_color(tokens.text)
            .child(self.text.clone());
        div().pl(self.grabbed.x).pt(self.grabbed.y).child(label)
    }
}

/// Where an entry goes from `from` in a list of `count`, when it has to be before the one that is at
/// `before` now. The result does not count the entry itself. `None` if it stays.
pub(crate) fn landing(from: usize, before: usize, count: usize) -> Option<usize> {
    let to = if from < before { before - 1 } else { before };
    let to = to.min(count.saturating_sub(1));
    (to != from && from < count).then_some(to)
}

#[cfg(test)]
mod tests {
    use super::landing;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;

    #[test]
    fn an_entry_lands_where_the_mark_is() {
        // a b c d: a before d is b c a d.
        assert_eq!(landing(0, 3, 4), Some(2));
        assert_eq!(landing(3, 0, 4), Some(0));
        assert_eq!(landing(0, 4, 4), Some(3));
        // Next to itself.
        assert_eq!(landing(1, 1, 4), None);
        assert_eq!(landing(1, 2, 4), None);
        // The list got shorter meanwhile.
        assert_eq!(landing(0, 9, 2), Some(1));
        assert_eq!(landing(1, 9, 2), None);
        assert_eq!(landing(2, 0, 2), None);
    }
}
