//! Work on every core: data-parallel helpers for engine systems.
//!
//! The helpers are deterministic as long as the closure only reads shared data: results come back in the order of the
//! input, whichever thread computed them. Physics shares the same threads.
//!
//! `SPARK_THREADS=1` runs everything on the calling thread, which is what to try first when a bug looks like a race.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::OnceLock;

use rayon::prelude::*;

/// Number of worker threads. The first call starts them, so every subsystem that shares them calls this first.
pub fn threads() -> usize {
    static THREADS: OnceLock<usize> = OnceLock::new();
    *THREADS.get_or_init(|| {
        if cfg!(target_arch = "wasm32") {
            // A browser gives no threads. Left alone, the pool of rayon runs its work on the calling one.
            return 1;
        }
        let wanted = std::env::var("SPARK_THREADS").ok().and_then(|n| n.trim().parse::<usize>().ok()).filter(|n| *n > 0);
        let count = wanted.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get())).min(64);
        let pool = rayon::ThreadPoolBuilder::new().num_threads(count).thread_name(|i| format!("spark-worker-{i}"));
        // An embedding application may have started the pool already.
        if let Err(e) = pool.build_global() {
            log::debug!("worker threads: {e}");
        }
        rayon::current_num_threads()
    })
}

/// A worker's panic becomes a panic of the caller, so that the crash report names it.
fn reported<R>(work: impl FnOnce() -> R) -> R {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(result) => result,
        Err(payload) => {
            let text = payload
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".into());
            panic!("a worker thread failed: {text}");
        }
    }
}

/// Runs `work` on a worker thread some time later, on the calling thread right away where there are no others. For short
/// jobs like reading a piece of a file: a long one keeps a core from the game.
pub fn spawn(work: impl FnOnce() + Send + 'static) {
    if threads() == 1 {
        work();
    } else {
        rayon::spawn(work);
    }
}

/// Applies `f` to every item and returns the results in order. `batch` is the least number of items worth handing to a
/// thread: shorter lists run on the calling thread.
pub fn map<T: Sync, R: Send>(items: &[T], batch: usize, f: impl Fn(&T) -> R + Sync + Send) -> Vec<R> {
    let batch = batch.max(1);
    if items.len() < batch * 2 || threads() == 1 {
        return items.iter().map(f).collect();
    }
    reported(|| items.par_iter().with_min_len(batch).map(f).collect())
}

/// Splits `items` into pieces of `size` and lets `f` change them, given the index of the first item of the piece.
pub fn for_each_chunk<T: Send>(items: &mut [T], size: usize, f: impl Fn(usize, &mut [T]) + Sync + Send) {
    let size = size.max(1);
    if items.len() <= size || threads() == 1 {
        items.chunks_mut(size).enumerate().for_each(|(i, chunk)| f(i * size, chunk));
        return;
    }
    reported(|| items.par_chunks_mut(size).enumerate().for_each(|(i, chunk)| f(i * size, chunk)));
}
