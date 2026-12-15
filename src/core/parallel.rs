//! Bounded worker threads for work that mostly waits on subprocesses.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Threads for work that waits on local subprocesses such as git: one per core, at least 2 and
/// at most 16.
pub fn workers() -> usize {
    std::thread::available_parallelism()
        .map_or(4, usize::from)
        .clamp(2, 16)
}

/// Runs `work` on every item with at most `limit` threads at once; results keep the item order.
pub fn parallel<T: Sync, R: Send>(
    items: &[T],
    limit: usize,
    work: impl Fn(&T) -> R + Sync,
) -> Vec<R> {
    // One item needs no thread.
    if let [only] = items {
        return vec![work(only)];
    }
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new(items.iter().map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..limit.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = items.get(index) else { break };
                    let result = work(item);
                    if let Ok(mut slots) = results.lock() {
                        slots[index] = Some(result);
                    }
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::parallel;

    #[test]
    fn results_keep_the_item_order() {
        let items: Vec<u64> = (0..50).collect();
        let doubled = parallel(&items, 8, |item| {
            // Later items finish first.
            std::thread::sleep(std::time::Duration::from_micros(500 - item * 10));
            item * 2
        });
        assert_eq!(
            doubled,
            items.iter().map(|item| item * 2).collect::<Vec<_>>()
        );
    }
}
