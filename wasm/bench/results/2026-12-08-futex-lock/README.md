# Futex lock: before and after (2026-12-08)

The interpreter lock, `threading.Lock` and imre-host's WASI lock moved from a
`Mutex<bool>` + `Condvar` to the three-state futex lock of *Rust Atomics and
Locks* ch. 9 (`crates/imre-runtime/src/objects/futex.rs`).

- Programs: `wasm/examples/threads.py`, `futures.py`, `lock_pingpong.py`
  (20,000 hand-offs between two threads through two Locks).
- Before: codex/wasm at c46d8f78e+656de1c40; after: the same plus this change.
  Native release builds, and wasm32-wasip1-threads (stack switching) under
  each arm's own imre-host.
- Output: identical before and after on every program, native and imre-host;
  threads.py and futures.py match CPython.

hyperfine medians (`*.json`; native 2 warm-ups + 15 runs, imre-host 1 + 10):

| program | native before | native after | imre-host before | imre-host after |
| --- | ---: | ---: | ---: | ---: |
| lock_pingpong | 105.7 ms | 105.7 ms | 289.0 ms | 289.9 ms |
| threads | 212.0 ms | 212.0 ms | 475.4 ms | 471.9 ms |
| futures | 501.9 ms | 502.0 ms | 746.3 ms | 739.9 ms |

No wall-time change. threads.py and futures.py are dominated by their sleeps.
The ping-pong flamegraphs (`pingpong-base.svg`, `pingpong-after.svg`) put about
95% of samples in the kernel's futex wait, wake and scheduler in both arms:
every hand-off is a real sleep and wake-up, and the lock's own code is about 1%.
`perf stat -r 5` (two interleaved rounds) showed fewer context switches and
less CPU after (29–37k vs 41k switches; 83–106 vs 126–128 ms task-clock), but
with 8–25% run-to-run variance, so it is not claimed as a speed-up.
