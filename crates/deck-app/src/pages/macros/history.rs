//! Undo and redo in the editor.

use deck_macros::Macro;
use std::time::{Duration, Instant};

/// Changes of the same kind that follow each other faster than this are undone together, so that
/// undo takes back a word and not a letter.
const SAME_CHANGE: Duration = Duration::from_millis(1000);
/// How many steps are kept.
const LIMIT: usize = 200;

/// The earlier and the undone states of a macro.
#[derive(Default)]
pub struct History {
    past: Vec<Macro>,
    future: Vec<Macro>,
    last: Option<(String, Instant)>,
}

impl History {
    /// Notes the state before a change. `kind` names what is changed, for typing and dragging that
    /// make many small changes; an empty one is always a step of its own.
    pub fn record(&mut self, before: Macro, kind: &str, now: Instant) {
        self.future.clear();
        let continues = !kind.is_empty()
            && (self.last.as_ref())
                .is_some_and(|(last, at)| last == kind && now.duration_since(*at) < SAME_CHANGE);
        self.last = Some((kind.to_owned(), now));
        if continues {
            return;
        }
        if self.past.len() == LIMIT {
            self.past.remove(0);
        }
        self.past.push(before);
    }

    /// The state before the last change; `now` is the one that redo returns to.
    pub fn undo(&mut self, now: &Macro) -> Option<Macro> {
        let earlier = self.past.pop()?;
        self.future.push(now.clone());
        self.last = None;
        Some(earlier)
    }

    /// The state that was undone last.
    pub fn redo(&mut self, now: &Macro) -> Option<Macro> {
        let later = self.future.pop()?;
        self.past.push(now.clone());
        self.last = None;
        Some(later)
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_is_undone_in_one_step_and_a_new_change_ends_redo() {
        let start = Instant::now();
        let later = |ms| start + Duration::from_millis(ms);
        let named = |name: &str| Macro {
            name: name.into(),
            ..Macro::new("")
        };
        let mut history = History::default();
        history.record(named(""), "name", later(0));
        history.record(named("a"), "name", later(300));
        history.record(named("ab"), "name", later(600));
        // After a pause.
        history.record(named("abc"), "name", later(5000));
        history.record(named("abcd"), "", later(5001));
        history.record(named("e"), "", later(5002));

        let now = named("f");
        let mut names = Vec::new();
        let mut current = now.clone();
        while let Some(earlier) = history.undo(&current) {
            names.push(earlier.name.clone());
            current = earlier;
        }
        assert_eq!(names, ["e", "abcd", "abc", ""]);
        assert_eq!(history.redo(&current).unwrap().name, "abc");
        assert!(history.can_redo());
        history.record(named("abc"), "", later(9000));
        assert!(!history.can_redo() && history.can_undo());
    }
}
