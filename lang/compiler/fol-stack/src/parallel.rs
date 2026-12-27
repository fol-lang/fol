//! Work shared among threads, with results in the order of the input.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Stack of every worker thread.
const WORKER_STACK: usize = 16 * 1024 * 1024;

/// The most threads that one call starts.
const MAX_WORKERS: usize = 16;

/// How many threads `items` pieces of work are shared among.
pub fn workers_for(items: usize) -> usize {
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    items.min(cores).clamp(1, MAX_WORKERS)
}

/// Applies `work` to every item. A panic in a worker resumes on the caller.
pub fn map_parallel<T: Send, R: Send>(items: Vec<T>, work: impl Fn(T) -> R + Sync) -> Vec<R> {
    map_parallel_with(items, || (), |(), item| work(item))
}

/// Applies `work` to every item, with a state that each worker makes for
/// itself and keeps from one item to the next.
pub fn map_parallel_with<T: Send, S, R: Send>(
    items: Vec<T>,
    state: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, T) -> R + Sync,
) -> Vec<R> {
    let workers = workers_for(items.len());
    if workers == 1 {
        let mut state = state();
        return items
            .into_iter()
            .map(|item| work(&mut state, item))
            .collect();
    }
    let slots: Vec<Mutex<(Option<T>, Option<R>)>> = items
        .into_iter()
        .map(|item| Mutex::new((Some(item), None)))
        .collect();
    let next = AtomicUsize::new(0);
    let run = || {
        let mut state = state();
        while let Some(slot) = slots.get(next.fetch_add(1, Ordering::Relaxed)) {
            let item = slot.lock().expect("work slot").0.take();
            let result = work(&mut state, item.expect("each slot is taken once"));
            slot.lock().expect("work slot").1 = Some(result);
        }
    };
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|_| {
                std::thread::Builder::new()
                    .name("fol-worker".to_string())
                    .stack_size(WORKER_STACK)
                    .spawn_scoped(scope, run)
                    .expect("start a worker thread")
            })
            .collect();
        for handle in handles {
            if let Err(payload) = handle.join() {
                std::panic::resume_unwind(payload);
            }
        }
    });
    slots
        .into_iter()
        .map(|slot| slot.into_inner().expect("work slot").1)
        .map(|result| result.expect("each slot is filled once"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{map_parallel, map_parallel_with};

    #[test]
    fn results_keep_the_order_of_the_items() {
        let doubled = map_parallel((0..5_000usize).collect(), |item| item * 2);
        assert!(doubled.iter().enumerate().all(|(at, &item)| item == at * 2));
        assert!(map_parallel(Vec::<u8>::new(), |item| item).is_empty());
    }

    #[test]
    fn a_worker_keeps_its_state() {
        let counts = map_parallel_with(
            vec![(); 1_000],
            || 0usize,
            |seen, ()| {
                *seen += 1;
                *seen
            },
        );
        let firsts = counts.iter().filter(|&&count| count == 1).count();
        assert!((1..=super::MAX_WORKERS).contains(&firsts));
    }

    #[test]
    fn a_panic_reaches_the_caller() {
        let outcome = std::panic::catch_unwind(|| {
            map_parallel((0..64).collect(), |item: i32| assert_ne!(item, 40));
        });
        assert!(outcome.is_err());
    }
}
