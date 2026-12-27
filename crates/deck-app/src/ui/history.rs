//! Undo and redo in an editor, whatever it edits.

use std::time::{Duration, Instant};

/// Changes of the same kind that follow each other faster than this are undone together, so that
/// undo takes back a word and not a letter.
const SAME_CHANGE: Duration = Duration::from_millis(1000);
/// How many steps are kept.
const LIMIT: usize = 200;

/// The earlier and the undone states of what is edited.
#[derive(Debug, Clone)]
pub struct History<T> {
    past: Vec<T>,
    future: Vec<T>,
    last: Option<(String, Instant)>,
}

// Not derived, as `T` needs no default.
impl<T> Default for History<T> {
    fn default() -> Self {
        Self {
            past: Vec::new(),
            future: Vec::new(),
            last: None,
        }
    }
}

impl<T: Clone> History<T> {
    /// Notes the state before a change. `kind` names what is changed, for typing and dragging that
    /// make many small changes; an empty one is always a step of its own.
    pub fn record(&mut self, before: T, kind: &str, now: Instant) {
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

    /// Lets the next change be a step of its own, whatever its kind.
    pub fn end_step(&mut self) {
        self.last = None;
    }

    /// The state before the last change; `now` is the one that redo returns to.
    pub fn undo(&mut self, now: &T) -> Option<T> {
        let earlier = self.past.pop()?;
        self.future.push(now.clone());
        self.last = None;
        Some(earlier)
    }

    /// The state before the last change, which is given up as if it had never been made: nothing brings it back.
    pub fn give_up(&mut self) -> Option<T> {
        self.last = None;
        self.past.pop()
    }

    /// The state that was undone last.
    pub fn redo(&mut self, now: &T) -> Option<T> {
        let later = self.future.pop()?;
        self.past.push(now.clone());
        self.last = None;
        Some(later)
    }

    /// Whether there is an earlier state.
    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    /// Whether something was undone.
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
        let named = |name: &str| name.to_owned();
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
            names.push(earlier.clone());
            current = earlier;
        }
        assert_eq!(names, ["e", "abcd", "abc", ""]);
        assert_eq!(history.redo(&current).unwrap(), "abc");
        assert!(history.can_redo());
        history.record(named("abc"), "", later(9000));
        assert!(!history.can_redo() && history.can_undo());

        // Two drags of the same thing.
        let mut history = History::default();
        history.record(named(""), "drag", later(0));
        history.end_step();
        history.record(named("a"), "drag", later(10));
        assert_eq!(history.undo(&named("ab")).unwrap(), "a");
        assert_eq!(history.undo(&named("a")).unwrap(), "");
        history.record(named("b"), "drag", later(20));
        assert_eq!(history.give_up().unwrap(), "b");
        assert!(!history.can_undo() && !history.can_redo());
    }
}
