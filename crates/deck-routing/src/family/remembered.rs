//! Remembers processes for a while after they have ended.
//!
//! Windows does not give a child to anybody else when its parent ends: the number of the parent stays, and
//! nobody can tell any more whose it was.

use super::Process;
use std::time::{Duration, Instant};

/// How long one that has ended is remembered.
const KEPT: Duration = Duration::from_secs(10 * 60);

/// The processes that were seen.
#[derive(Default)]
pub(super) struct Remembered {
    /// Each with when it was first missed.
    seen: Vec<(Process, Option<Instant>)>,
}

impl Remembered {
    /// Takes in the processes that run now, by number and start. `ask` is for those that are new.
    pub fn update(
        &mut self,
        now: Instant,
        running: &[(u32, u64)],
        mut ask: impl FnMut(usize) -> Process,
    ) {
        for (process, ended) in &mut self.seen {
            match running.contains(&(process.id, process.started)) {
                true => *ended = None,
                false => *ended = ended.or(Some(now)),
            }
        }
        self.seen
            .retain(|(_, ended)| ended.is_none_or(|at| now.saturating_duration_since(at) < KEPT));
        for (index, key) in running.iter().enumerate() {
            let mut known = self.seen.iter().map(|(p, _)| (p.id, p.started));
            if !known.any(|known| known == *key) {
                self.seen.push((ask(index), None));
            }
        }
    }

    /// The one with this number that runs.
    pub fn running(&self, id: u32) -> Option<&Process> {
        let mut running = self.seen.iter().filter(|(_, ended)| ended.is_none());
        running.find(|(p, _)| p.id == id).map(|(p, _)| p)
    }

    /// The one with the number of a parent that ran when the child was started: the last one before that.
    pub fn parent(&self, child: &Process) -> Option<&Process> {
        let processes = self.seen.iter().map(|(process, _)| process);
        let older = processes.filter(|p| {
            p.id == child.parent && p.id != child.id && p.started != 0 && p.started <= child.started
        });
        older.max_by_key(|p| p.started)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(id: u32, parent: u32, started: u64) -> Process {
        Process {
            id,
            parent,
            started,
            names: vec![format!("{id} from {started}")],
            files: Vec::new(),
        }
    }

    #[test]
    fn a_parent_is_known_for_ten_minutes_after_its_end() {
        let mut seen = Remembered::default();
        let start = Instant::now();
        let at = |minutes: u64| start + Duration::from_secs(minutes * 60);
        let update = |seen: &mut Remembered, now, all: &[Process]| {
            let running: Vec<_> = all.iter().map(|p| (p.id, p.started)).collect();
            seen.update(now, &running, |index| all[index].clone());
        };
        let (launcher, game) = (process(10, 1, 100), process(20, 10, 200));
        update(&mut seen, at(0), &[launcher.clone(), game.clone()]);
        assert_eq!(seen.running(10), Some(&launcher));
        // The launcher ends, and something else gets its number.
        let other = process(10, 1, 300);
        update(&mut seen, at(1), &[game.clone(), other.clone()]);
        assert_eq!(seen.running(10), Some(&other));
        assert_eq!(seen.parent(&game), Some(&launcher));
        assert_eq!(seen.parent(&process(30, 10, 400)), Some(&other));
        update(&mut seen, at(10), &[game.clone(), other.clone()]);
        assert_eq!(seen.parent(&game), Some(&launcher));
        update(&mut seen, at(11), &[game.clone(), other]);
        assert_eq!(seen.parent(&game), None);
        assert_eq!(seen.running(20), Some(&game));
    }

    #[test]
    fn one_whose_start_is_not_known_is_nobodys_parent() {
        let mut seen = Remembered::default();
        let all = [process(10, 1, 0), process(20, 10, 200)];
        seen.update(Instant::now(), &[(10, 0), (20, 200)], |i| all[i].clone());
        assert_eq!(seen.parent(&all[1]), None);
    }
}
