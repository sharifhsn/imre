//! Parallel evaluation of speculative, independent integer reductions.
//!
//! A worker sees only signed integers and its private stack. It never touches
//! a Python owner, a thread-local exception or the interpreter lock. The
//! calling thread is the only one allowed to commit the final result.

/// Outside the signed 63-bit interval of every admitted value.
const RETRY: i64 = i64::MIN;
const BLOCK: i64 = 8192;
type Worker = unsafe extern "C" fn(i64, i64, i64, *const i64) -> i64;

struct Reduction<'a> {
    first: i64,
    stop: i64,
    seed: i64,
    inputs: &'a [i64],
    minimum: bool,
    worker: Worker,
}

impl Reduction<'_> {
    fn combine(&self, a: i64, b: i64) -> i64 {
        if a == RETRY || b == RETRY {
            RETRY
        } else if self.minimum {
            a.min(b)
        } else {
            a.max(b)
        }
    }

    fn evaluate(&self, first: i64, end: i64, seed: i64) -> i64 {
        // SAFETY: only the compiler-created worker for these inputs is passed.
        // The immutable input slice stays live until all workers have joined.
        unsafe { (self.worker)(first, end, seed, self.inputs.as_ptr()) }
    }

    fn run(&self) -> i64 {
        #[cfg(not(target_family = "wasm"))]
        if self.stop - self.first >= BLOCK * 8 {
            let workers = std::thread::available_parallelism()
                .map_or(1, usize::from)
                .min(16)
                .min(((self.stop - self.first) / BLOCK) as usize);
            if workers > 1 {
                return self.parallel(workers);
            }
        }
        self.evaluate(self.first, self.stop, self.seed)
    }

    #[cfg(not(target_family = "wasm"))]
    fn parallel(&self, workers: usize) -> i64 {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::thread;

        // Stripe contiguous blocks. A failed guard in one stripe invalidates
        // the entire speculation, even if the failed value would lose.
        let cancelled = AtomicBool::new(false);
        let stripe = |id: usize| {
            let mut first = self.first + BLOCK * id as i64;
            let mut value = self.seed;
            while first < self.stop && !cancelled.load(Ordering::Relaxed) {
                value = self.evaluate(first, (first + BLOCK).min(self.stop), value);
                if value == RETRY {
                    cancelled.store(true, Ordering::Relaxed);
                    break;
                }
                first += BLOCK * workers as i64;
            }
            value
        };
        thread::scope(|scope| {
            let mut joins = Vec::with_capacity(workers - 1);
            for id in 1..workers {
                match thread::Builder::new().spawn_scoped(scope, move || stripe(id)) {
                    Ok(handle) => joins.push(handle),
                    Err(_) => {
                        cancelled.store(true, Ordering::Relaxed);
                        return RETRY;
                    }
                }
            }
            let mut result = stripe(0);
            for handle in joins {
                result = self.combine(result, handle.join().unwrap_or(RETRY));
            }
            result
        })
    }
}

/// # Safety
/// The range bounds, seed and captures must be untagged signed 63-bit integers.
/// `inputs` must address `count` integers for the duration of this synchronous
/// call. `worker` must be a pure, bounded compiler-generated block evaluator
/// over that same input layout. It must return a signed 63-bit result or RETRY.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn imre_range_extremum(
    first: i64,
    stop: i64,
    seed: i64,
    minimum: bool,
    inputs: *const i64,
    count: u64,
    worker: Worker,
) -> i64 {
    // SAFETY: the caller supplies a non-null aligned stack allocation.
    let inputs = unsafe { std::slice::from_raw_parts(inputs, count as usize) };
    Reduction {
        first,
        stop,
        seed,
        inputs,
        minimum,
        worker,
    }
    .run()
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "C" fn nearest(first: i64, end: i64, mut best: i64, values: *const i64) -> i64 {
        // SAFETY: each test supplies the two integers below.
        let [target, failed] = unsafe { *values.cast::<[i64; 2]>() };
        for i in first..end {
            if i == failed {
                return RETRY;
            }
            best = best.min((i - target).abs());
        }
        best
    }

    #[test]
    fn independent_blocks_retain_seed_and_propagate_failed_guards() {
        for (inputs, expected) in [([41000, RETRY], 0), ([-33, RETRY], 16), ([0, 90000], RETRY)] {
            let reduction = Reduction {
                first: -17,
                stop: 100001,
                seed: 123,
                inputs: &inputs,
                minimum: true,
                worker: nearest,
            };
            assert_eq!(reduction.run(), expected);
            #[cfg(not(target_family = "wasm"))]
            assert_eq!(reduction.parallel(3), expected);
        }
    }
}
