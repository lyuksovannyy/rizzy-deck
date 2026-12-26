//! What is hidden in the texts of entries, and how that looks.
//!
//! GPUI Fast cannot blur a text, and the clear one would have to be on the screen for that. So the
//! dots of [`Masked`] are drawn on a quiet rounded fill, and the clear text is not even in the frame.

use crate::theme::{ActiveTokens as _, radius};
use deck_clipboard::{Engine, Entry, EntryId, Masked};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;

/// How many dots in a row are something hidden, and not the bullets of a list.
const RUN: usize = 5;

/// Which texts may be read. Every text of an entry that is shown comes from here.
pub(super) struct Veil {
    /// Whether addresses and credentials are hidden. Secrets are, whatever this says.
    pub hides: bool,
    /// The entry that the user asked to see, with its text if it is a secret.
    revealed: Option<(EntryId, String)>,
}

impl Veil {
    /// With `hides` addresses and credentials are hidden.
    pub const fn new(hides: bool) -> Self {
        Self {
            hides,
            revealed: None,
        }
    }

    /// Whether the user asked to see this entry.
    pub fn is_revealed(&self, id: EntryId) -> bool {
        self.revealed().is_some_and(|revealed| revealed == id)
    }

    /// The entry that the user asked to see.
    pub fn revealed(&self) -> Option<EntryId> {
        self.revealed.as_ref().map(|(id, _)| *id)
    }

    /// Shows one entry as it is, and no other one.
    pub fn reveal(&mut self, entry: &Entry, engine: &Engine) {
        let secret = match entry.is_secret() {
            // It is in memory, so this neither waits nor fails.
            true => engine.text_of(entry).unwrap_or_default(),
            false => String::new(),
        };
        self.revealed = Some((entry.id, secret));
    }

    /// Hides everything again. Whether something was shown.
    pub fn close(&mut self) -> bool {
        self.revealed.take().is_some()
    }

    /// The first `most` bytes of the text of an entry, as far as it may be read. Of a long text only
    /// what [`Entry::text`] has.
    pub fn text(&self, entry: &Entry, most: usize) -> Masked {
        match &self.revealed {
            Some((id, secret)) if *id == entry.id => match entry.is_secret() {
                true => Masked::plain(secret, most),
                false => Masked::plain(&entry.text, most),
            },
            _ if self.hides || entry.is_secret() => entry.masked(most),
            _ => Masked::plain(&entry.text, most),
        }
    }

    /// Whether something of an entry is hidden unless the user asks for it.
    pub fn covers(&self, entry: &Entry) -> bool {
        entry.is_secret() || (self.hides && entry.masked(usize::MAX).is_hiding())
    }
}

/// Where dots stand for something in a text that was cut or joined since it was
/// [masked](Masked).
pub(super) fn dots_in(text: &str) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    for (at, dot) in text.match_indices('\u{2022}') {
        match runs.last_mut() {
            Some(run) if run.end == at => run.end = at + dot.len(),
            _ => runs.push(at..at + dot.len()),
        }
    }
    runs.retain(|run| run.len() >= RUN * '\u{2022}'.len_utf8());
    runs
}

/// A text with a fill behind these places.
pub(super) fn spoiler(text: StyledText, hidden: Vec<Range<usize>>, cx: &App) -> Div {
    let fill_color = cx.tokens().pressed;
    let layout = text.layout().clone();
    // Behind the text, which has its places by the time this is painted.
    let fills = (!hidden.is_empty()).then(|| {
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                for range in &hidden {
                    for line in lines_of(&layout, range) {
                        let fill = fill(line.intersect(&bounds), fill_color);
                        window.paint_quad(fill.corner_radii(px(radius::SMALL)));
                    }
                }
            },
        )
        .absolute()
        .inset_0()
    });
    div()
        .min_w_0()
        .when(fills.is_some(), |this| this.relative())
        .children(fills)
        .child(text)
}

/// The boxes around a part of a text, one for each line that it is on. What was cut off has none.
fn lines_of(layout: &TextLayout, range: &Range<usize>) -> Vec<Bounds<Pixels>> {
    let height = layout.line_height();
    let dot = '\u{2022}'.len_utf8();
    let mut lines: Vec<Bounds<Pixels>> = Vec::new();
    for at in range.clone().step_by(dot) {
        let ends = (
            layout.position_for_index(at),
            layout.position_for_index(at + dot),
        );
        let (Some(start), Some(end)) = ends else {
            break;
        };
        // A dot at the end of a line ends where the next one starts.
        if end.y != start.y {
            continue;
        }
        match lines.last_mut() {
            Some(line) if line.top() == start.y => line.size.width = end.x - line.left(),
            _ => lines.push(Bounds::new(start, size(end.x - start.x, height))),
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    // GPUI has a `test` of its own.
    use core::prelude::v1::test;
    use deck_clipboard::content::{Content, KDE_SECRET};
    use deck_clipboard::{Config, Options};

    #[test]
    fn an_entry_is_readable_only_while_it_is_revealed() {
        let folder = tempfile::tempdir().unwrap();
        let options = Options::new(folder.path(), Config::default());
        let (engine, _) = Engine::open(options).unwrap();
        let add = |content: Content| {
            let id = engine.add(content, None).unwrap();
            engine.snapshot().entry(id).unwrap().clone()
        };
        let secret = add(Content::text("hunter2").with(KDE_SECRET, *b"secret"));
        let mail = add(Content::text("to maria@example.com"));
        let plain = add(Content::text("plain"));

        let mut veil = Veil::new(true);
        let text = |veil: &Veil, entry| veil.text(entry, 1000).text;
        assert_eq!(text(&veil, &secret), "••••••••");
        assert_eq!(text(&veil, &mail), "to m•••••@•••••.com");
        assert_eq!(text(&veil, &plain), "plain");
        assert!(veil.covers(&secret) && veil.covers(&mail) && !veil.covers(&plain));

        veil.reveal(&secret, &engine);
        assert_eq!(text(&veil, &secret), "hunter2");
        assert_eq!(text(&veil, &mail), "to m•••••@•••••.com");
        veil.reveal(&mail, &engine);
        assert_eq!(text(&veil, &secret), "••••••••");
        assert_eq!(text(&veil, &mail), "to maria@example.com");
        assert!(veil.close() && !veil.close());

        // The setting is about addresses and tokens, and not about secrets.
        veil.hides = false;
        assert_eq!(text(&veil, &secret), "••••••••");
        assert_eq!(text(&veil, &mail), "to maria@example.com");
        assert!(veil.covers(&secret) && !veil.covers(&mail));
    }

    #[test]
    fn bullets_are_no_spoilers() {
        assert!(dots_in("• one\n• two").is_empty());
        assert_eq!(dots_in("a•••••@•••••.com"), [1..16, 17..32]);
    }
}
