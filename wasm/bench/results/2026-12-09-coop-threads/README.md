# Cooperative threads in a component: wall time (2026-12-09)

- **What ran:** `wasm/coop/bench.sh` (hyperfine `-N`, 1 warm-up + 10 runs) on
  codex/wasm at 441d0359a, which has the same code as 1526be5df.
- **Host:** a quiet window. Tctl was 70.6 °C at the start, and nothing was in
  Metro's queue.

Arms:
- **cpython:** Python 3.13.
- **native:** Imre's native release build.
- **p1-threads imre-host:** wasm32-wasip1-threads (stack switching) under
  imre-host, which compiles the module on every run.
- **p3 asyncify / p3 wasmfx:** wasm32-wasip3 components with cooperative
  threads under stock wasmtime 48 (`-C cache=n`). They also compile on every
  run, like imre-host.
- **p3 wasmfx precompiled:** the same component from `wasmtime compile`.
  Execution alone.

Programs:
- `thread_start`: start and join 2,000 threads, one at a time.
- `lock_pingpong`: 20,000 hand-offs between two threads through two Locks.
- `threads` and `futures`: mostly sleeps.
- `cpu_calls`: single-threaded `fib(32)`, then 200,000 dict and list updates
  and a sort.

Every arm printed the same output as CPython.

Medians in ms (min–max):

| program | cpython | native | p1-threads imre-host | p3 asyncify | p3 wasmfx | p3 wasmfx precompiled |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| thread_start | 83.4 | 31.8 | 278.8 | 466.4 | 188.1 | **13.9** (13–14) |
| lock_pingpong | 122.7 | 105.4 | 274.5 | 489.6 | 211.0 | **33.3** (32–34) |
| threads | 231.5 | 212.1 | 399.6 | 1072.7 (673–1221) | 561.9 (425–755) | 218.9 |
| futures | 521.7 | 502.0 | 675.1 | 956.6 | 691.1 | 508.8 |
| cpu_calls | 247.7 | 100.5 | 423.0 | 751.0 | 430.0 | 222.6 |

What this shows:

- **Threads are cheap when they don't need to be parallel.** Precompiled, a
  cooperative thread's whole life (start, run, join) costs about 7 µs, against
  16 µs for a native OS thread. A lock hand-off costs about 1.7 µs, against
  5 µs natively.
  - The cause: native threads sleep and wake through the kernel's futex.
    Cooperative threads switch inside wasmtime, with no kernel call.
  - The trade: they never run in parallel.
- **Compile time dominates short runs.** The gap between p3 wasmfx and its
  precompiled build is the Cranelift compile: about 175–210 ms for these 1.7–1.9
  MB components. imre-host pays the same cost.
  - Shipping precompiled artifacts, or turning wasmtime's cache back on, removes
    that cost on the server.
  - Browsers have their own tiered compilation.
- **Asyncify costs about 1.4–2.5× over stack switching** with compilation
  included. This matches `wasm/SIZE.md`.
- **The stack pointer behind a function call** (cooperative threads keep it in
  context slot 0) is not visible at this resolution: `cpu_calls` takes 430.0
  ms on p3 wasmfx and 423.0 ms on p1-threads imre-host, both compiling on every
  run.
  - That is two different hosts, so it is no exact comparison.
  - Measuring execution alone on p1 would need imre-host to accept precompiled
    modules, which it doesn't.
  - Precompiled, `cpu_calls` runs 2.2× slower than native and 1.1× faster than
    CPython.
- **`threads` under p3 with compilation varies widely** (673–1221 ms for
  asyncify). Its sleeps overlap with compilation differently from run to run.
  Precompiled, it is steady at 218.9 ms, near native's 212.1.

Files: `*.json` (hyperfine exports) and `hyperfine.txt`.
