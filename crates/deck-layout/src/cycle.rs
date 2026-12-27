/// What the next press of the shortcut gives: the best result, up to three others, what was there
/// before, and then the best one again.
///
/// It is for the text of a selection and for the layouts of typed keys alike. When a press goes on with
/// a cycle, and when it starts a new one, is up to its owner.
#[derive(Clone, PartialEq, Eq)]
pub struct Cycle<T> {
    /// The original is the last one.
    steps: Vec<T>,
    at: usize,
}

/// How many results there are besides the best one.
const OTHERS: usize = 3;

impl<T> Cycle<T> {
    /// Starts at the first of `results`, the best one. `None` if there is none.
    pub fn new(results: impl IntoIterator<Item = T>, original: T) -> Option<Self> {
        let mut steps: Vec<T> = results.into_iter().take(1 + OTHERS).collect();
        if steps.is_empty() {
            return None;
        }
        steps.push(original);
        Some(Self { steps, at: 0 })
    }

    /// What is there now.
    pub fn current(&self) -> &T {
        &self.steps[self.at]
    }

    /// Whether [`current`](Self::current) is what was there before the first press.
    pub fn is_original(&self) -> bool {
        self.at + 1 == self.steps.len()
    }

    /// Goes on, and returns what has to be there now.
    pub fn advance(&mut self) -> &T {
        self.at = (self.at + 1) % self.steps.len();
        self.current()
    }
}

/// Without the content, which can be what the user typed.
impl<T> std::fmt::Debug for Cycle<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cycle")
            .field("steps", &self.steps.len())
            .field("at", &self.at)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn with_one_result_the_second_press_is_the_undo() {
        let mut cycle = Cycle::new(["new"], "old").unwrap();
        assert_eq!((*cycle.current(), cycle.is_original()), ("new", false));
        assert_eq!(*cycle.advance(), "old");
        assert!(cycle.is_original());
        assert_eq!(*cycle.advance(), "new");
    }

    #[test]
    fn it_goes_around_the_best_four() {
        let mut cycle = Cycle::new(1..=9, 0).unwrap();
        let seen: Vec<_> = (0..6).map(|_| *cycle.advance()).collect();
        assert_eq!(seen, [2, 3, 4, 0, 1, 2]);
        assert_eq!(Cycle::new([], 0), None);
    }

    #[test]
    fn it_does_not_print_the_text() {
        let cycle = Cycle::new(["secret"], "word").unwrap();
        assert_eq!(format!("{cycle:?}"), "Cycle { steps: 2, at: 0 }");
    }
}
