//! Work that only waits, done for several things at the same time.

use parking_lot::Mutex;

/// Does this for each item, all at the same time, and returns the results in their order.
///
/// Each gets a thread, and this one helps. Where the system has no thread to give, there are fewer, and
/// it takes longer. A panic in one of them goes on here, once the others are done.
pub fn together<T: Send, R: Send>(items: &mut [T], act: impl Fn(&mut T) -> R + Sync) -> Vec<R> {
    let helpers = items.len().saturating_sub(1);
    let done = Mutex::new(Vec::with_capacity(items.len()));
    let waiting = Mutex::new(items.iter_mut().enumerate());
    let work = || {
        loop {
            // Its lock is over with this line.
            let next = waiting.lock().next();
            let Some((index, item)) = next else {
                return;
            };
            let result = act(item);
            done.lock().push((index, result));
        }
    };
    std::thread::scope(|scope| {
        for _ in 0..helpers {
            let thread = std::thread::Builder::new().name("radial-release".to_owned());
            if let Err(error) = thread.spawn_scoped(scope, work) {
                log::debug!("no thread to let go of the mice: {error}");
                break;
            }
        }
        work();
    });
    let mut done = done.into_inner();
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, result)| result).collect()
}

#[cfg(test)]
mod tests {
    use super::together;
    use std::sync::Barrier;

    #[test]
    fn all_are_done_at_the_same_time_and_in_order() {
        let mut items: Vec<usize> = (0..6).collect();
        // Nobody gets past it before everybody is there.
        let all = Barrier::new(items.len());
        let results = together(&mut items, |item| {
            all.wait();
            *item += 1;
            *item * 10
        });
        assert_eq!(results, [10, 20, 30, 40, 50, 60]);
        assert_eq!(items, [1, 2, 3, 4, 5, 6]);
        assert!(together(&mut [0; 0], |_| ()).is_empty());
    }
}
