//! What is open above the other windows, in which order, and what closes for what. Only the rules: nothing here
//! knows of windows, and [`super`] does what they say.
//!
//! - The palette is above everything else. When anything else opens, it closes.
//! - Otherwise the newest is on top, and one that is clicked comes to the top.
//! - Cards replace each other, but for those that [stay](Kind::stays).
//! - One press of Escape closes the topmost thing only.

use std::time::{Duration, Instant};

/// How far apart the two ways may be on which one press of Escape arrives: at the listener of the ring, which hears
/// every key, and at the window with the keyboard.
const SAME_PRESS: Duration = Duration::from_millis(250);

/// What can be open above the other windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Palette,
    Clipboard,
    Emoji,
    /// What was read on the screen.
    Scan,
    /// Looks for a code in front of a camera.
    Camera,
    /// Recognizes a song.
    Songs,
    /// An open radial menu. It never has the keyboard.
    Ring,
    /// The selection of a part of the screen.
    Area,
}

impl Kind {
    /// Whether it stays beside the others: it neither closes when another card opens, nor when it loses the
    /// keyboard. **This is the only place with that rule.** A card that is added here is no longer replaced by the
    /// others.
    pub fn stays(self) -> bool {
        matches!(self, Self::Songs)
    }

    /// Whether it closes when `new` opens.
    fn goes_for(self, new: Self) -> bool {
        match (self, new) {
            // It opens anew, or comes to the front.
            _ if self == new => false,
            (Self::Palette, _) => true,
            // It is only there for a moment, and lies over what is there.
            (_, Self::Ring) => false,
            // Nobody picks from a menu that something else has opened over.
            (Self::Ring, _) => true,
            _ => !self.stays(),
        }
    }
}

/// Who a press of Escape is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Escape {
    /// The window that got it.
    Window,
    /// The ring, and not the window that got it.
    Ring,
    /// Nobody: the ring has heard of it already, and is gone.
    Nobody,
}

/// What is open.
#[derive(Debug, Default)]
pub(crate) struct Stack {
    /// The topmost is the last.
    open: Vec<Kind>,
    /// Whether a window got an Escape that was for the ring that is open.
    is_seen: bool,
    /// When the ring took an Escape that no window has got yet.
    taken: Option<Instant>,
}

impl Stack {
    /// Something opens, or comes to the front. Returns what has to close for it, the topmost first; that is no
    /// longer open for the stack.
    pub fn opens(&mut self, kind: Kind) -> Vec<Kind> {
        if kind == Kind::Ring {
            (self.is_seen, self.taken) = (false, None);
        }
        let gone = self.leave(|other| other.goes_for(kind));
        self.open.retain(|other| *other != kind);
        self.open.push(kind);
        gone
    }

    /// A usual window opens, such as the main one. Returns what has to close for it.
    pub fn window_opens(&mut self) -> Vec<Kind> {
        self.leave(|kind| kind == Kind::Palette)
    }

    /// Everything closes. Returns what was open, the topmost first.
    pub fn close_all(&mut self) -> Vec<Kind> {
        self.leave(|_| true)
    }

    fn leave(&mut self, goes: impl Fn(Kind) -> bool) -> Vec<Kind> {
        let gone = (self.open.iter().rev().copied())
            .filter(|kind| goes(*kind))
            .collect();
        self.open.retain(|kind| !goes(*kind));
        gone
    }

    /// The user has clicked on something, or it has the keyboard now: it comes to the top, but not over the palette.
    pub fn raise(&mut self, kind: Kind) {
        if self.is_open(kind) {
            self.open.retain(|other| *other != kind);
            let is_under = self.top() == Some(Kind::Palette);
            let at = self.open.len() - usize::from(is_under);
            self.open.insert(at, kind);
        }
    }

    /// Something is gone.
    pub fn closed(&mut self, kind: Kind) {
        self.open.retain(|other| *other != kind);
    }

    /// The user has given up the ring, maybe with Escape.
    pub fn ring_cancelled(&mut self, now: Instant) {
        if self.is_open(Kind::Ring) && !self.is_seen {
            self.taken = Some(now);
        }
        self.closed(Kind::Ring);
    }

    /// A window got an Escape.
    pub fn escape(&mut self, now: Instant) -> Escape {
        let is_taken = (self.taken.take())
            .is_some_and(|taken| now.saturating_duration_since(taken) < SAME_PRESS);
        if self.is_open(Kind::Ring) {
            self.is_seen = true;
            Escape::Ring
        } else if is_taken {
            Escape::Nobody
        } else {
            Escape::Window
        }
    }

    /// Whether nothing else is open.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub fn is_alone(&self, kind: Kind) -> bool {
        self.open.iter().all(|other| *other == kind)
    }

    fn is_open(&self, kind: Kind) -> bool {
        self.open.contains(&kind)
    }

    fn top(&self) -> Option<Kind> {
        self.open.last().copied()
    }

    /// Everything that is open, the topmost first.
    #[cfg(test)]
    fn all(&self) -> Vec<Kind> {
        self.open.iter().rev().copied().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::Kind::*;
    use super::*;

    const REPLACE_EACH_OTHER: [Kind; 4] = [Clipboard, Emoji, Scan, Camera];

    fn stack(kinds: impl IntoIterator<Item = Kind>) -> Stack {
        let mut stack = Stack::default();
        for kind in kinds {
            stack.opens(kind);
        }
        stack
    }

    #[test]
    fn the_newest_is_on_top() {
        let mut stack = stack([Songs, Clipboard]);
        assert_eq!(stack.all(), [Clipboard, Songs]);
        assert_eq!(stack.opens(Ring), []);
        assert_eq!(stack.all(), [Ring, Clipboard, Songs]);
        assert!(!stack.is_alone(Ring));
        stack.closed(Ring);
        assert_eq!(stack.top(), Some(Clipboard));
        stack.closed(Clipboard);
        stack.closed(Songs);
        assert_eq!(stack.top(), None);
        stack.opens(Ring);
        assert!(stack.is_alone(Ring));
    }

    #[test]
    fn cards_replace_each_other_and_the_song_stays() {
        for old in REPLACE_EACH_OTHER {
            for new in REPLACE_EACH_OTHER.into_iter().filter(|new| *new != old) {
                let mut stack = stack([Songs, old]);
                assert_eq!(stack.opens(new), [old]);
                assert_eq!(stack.all(), [new, Songs]);
            }
        }
    }

    #[test]
    fn the_palette_closes_when_anything_else_opens() {
        for new in [Clipboard, Emoji, Scan, Camera, Songs, Ring, Area] {
            let mut stack = stack([Palette]);
            assert_eq!(stack.opens(new), [Palette]);
            assert_eq!(stack.all(), [new]);
        }
        let mut stack = stack([Songs, Palette]);
        assert_eq!(stack.window_opens(), [Palette]);
        assert_eq!(stack.all(), [Songs]);
        assert_eq!(stack.window_opens(), []);
    }

    #[test]
    fn a_click_brings_a_card_to_the_top_but_not_over_the_palette() {
        let mut cards = stack([Songs, Clipboard]);
        cards.raise(Songs);
        assert_eq!(cards.all(), [Songs, Clipboard]);
        // One that is not open does not open by that.
        cards.raise(Emoji);
        assert_eq!(cards.all(), [Songs, Clipboard]);

        let mut stack = stack([Songs, Palette]);
        stack.raise(Songs);
        assert_eq!(stack.all(), [Palette, Songs]);
        stack.raise(Palette);
        assert_eq!(stack.all(), [Palette, Songs]);
    }

    #[test]
    fn opening_again_closes_nothing_of_its_own() {
        let mut stack = stack([Clipboard, Songs]);
        // The clipboard had gone for the song.
        assert_eq!(stack.all(), [Songs]);
        assert_eq!(stack.opens(Songs), []);
        assert_eq!(stack.all(), [Songs]);
    }

    #[test]
    fn the_selection_of_an_area_is_alone_but_for_the_song() {
        let mut stack = stack([Songs, Emoji, Ring]);
        assert_eq!(stack.opens(Area), [Ring, Emoji]);
        assert_eq!(stack.all(), [Area, Songs]);
        assert_eq!(stack.opens(Palette), [Area]);
    }

    #[test]
    fn an_escape_over_a_card_closes_the_ring_only() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        // The window hears of it first.
        let mut first = stack([Clipboard, Ring]);
        assert_eq!(first.escape(at(0)), Escape::Ring);
        first.ring_cancelled(at(3));
        assert_eq!(first.escape(at(100)), Escape::Window, "the next press");

        // The ring does.
        let mut second = stack([Clipboard, Ring]);
        second.ring_cancelled(at(0));
        assert_eq!(second.escape(at(3)), Escape::Nobody);
        assert_eq!(second.escape(at(100)), Escape::Window, "the next press");

        // It was a right click, or no window has the keyboard.
        let mut third = stack([Clipboard, Ring]);
        third.ring_cancelled(at(0));
        assert_eq!(third.escape(at(300)), Escape::Window);

        // Something was picked.
        let mut fourth = stack([Clipboard, Ring]);
        fourth.closed(Ring);
        assert_eq!(fourth.escape(at(1)), Escape::Window);
        // One that has closed for something else took no Escape.
        let mut fifth = stack([Ring]);
        assert_eq!(fifth.opens(Clipboard), [Ring]);
        fifth.ring_cancelled(at(0));
        assert_eq!(fifth.escape(at(1)), Escape::Window);
    }
}
