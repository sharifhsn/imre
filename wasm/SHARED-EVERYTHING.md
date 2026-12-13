# Shared-everything threads: prototype scope

Status on 2026-12-08: scoping only. Imre's threads run today through
`wasm/host` (imre-host), which re-adds `wasi::thread-spawn` to wasmtime 48 on
core shared memory. Sharif asked for a scope of a shared-everything-threads
prototype built against the draft spec, so we can test it empirically
rather than wait for upstream.

## Where the proposal stands (checked 2026-12-08)

- Spec: WebAssembly/shared-everything-threads, a phase-1 draft that warns of
  frequent changes. It covers `shared` on globals, tables, functions, types,
  element and data segments, and tags, plus `thread_local` globals, the
  component builtins `thread.spawn_ref`, `thread.spawn_indirect` and
  `thread.available_parallelism`, and wait queues.
- wasm-tools: parser, validator, encoder and fuzzer support. Andrew Brown
  wrote most of it (2024–25), and Alex Crichton synced it to the current
  draft in #2828 (2026-12-02). Our wasmparser 0.264 has the
  `SHARED_EVERYTHING_THREADS` feature, so a validator is available.
- Wasmtime: tracking issue #9466 is open with no pull requests.
  #15265 (2026-11-13) removed the feature gates "so it all fails in
  validation", because inputs could panic Wasmtime. Wasmtime 48 still
  has `Config::wasm_shared_everything_threads`, but it rejects shared
  structs and arrays and has no runtime for shared globals or tables.
- V8 has a partial implementation in Turboshaft behind flags. The Chromium
  tracker (issues.chromium.org/42204563) needs a sign-in, so its details
  are unchecked.
- Toolchains: we found no pull request in LLVM, rustc, wasi-libc or
  Binaryen. clang cannot emit `shared` or `thread_local` globals.

Nobody has a runtime that runs a shared-everything program end to end.

## What Imre's threads module has per instance today

From `wasm/build/wasm32-wasip1-threads/threads.wasm` (wasmfx backend):

| item | today | under shared-everything |
|---|---|---|
| memory 0 (heap) | imported shared memory | unchanged |
| `__stack_pointer`, `__tls_base` | mutable globals, one per instance | `thread_local` globals |
| `__tls_size`, `__tls_align`, `__memory_base` | immutable globals | `shared` (trivial) |
| table 0, 393 funcrefs | one copy per instance, identical | `shared` table of shared funcs |
| fiber module: memory 1, globals `$next` and `$free`, table 1 of continuation refs, tag 0 | per instance, so fibers are per thread | must stay `thread_local`: the draft does not make continuations shareable |

With a shared heap and per-thread instances, every thread already runs
Python correctly. Shared-everything would remove the per-thread
instantiation and make indirect calls and globals shared rather than
copied. It does not change what Python code can do. Imre does not use
WasmGC objects, so shared structs and arrays bring nothing.

## Prototype plan

1. **Measure first.** Time thread start under imre-host (a program that
   starts and joins N threads) against native, with hyperfine. That is
   the cost a shared-everything build would remove. If it is small, stop
   here and keep the embedder. Not yet measured: it needs a quiet window
   on Aster.
2. **Rewriter.** Write a post-link pass using wasm-encoder and wasmparser.
   It would mark the stack and TLS globals `thread_local`, the immutable
   globals, table 0, the element segment and every function `shared`, and
   replace `wasi::thread-spawn` with a spawn import that takes a shared
   funcref. Then validate with wasmparser's shared-everything feature.
   This shows whether real Imre output can be made valid. Rust and C code
   reached through `call_indirect` must touch only shared state, and the
   validator will list what breaks.
   - Open question: the fiber module's continuation table.
3. **Wasmtime fork (the large part).** Wasmtime ties an instance to one
   `Store`, and a store is single-threaded. The prototype needs one
   instance with one `vmctx` per thread:
   - shared globals and tables stored outside the store, behind atomics;
   - a per-thread slot for `thread_local` globals;
   - shared functions compiled once.
   This touches wasmtime-environ translation, the Cranelift global and
   table lowering, and the `vm::Instance` layout. That is the code #15265
   just withdrew. Weeks of work, not days, and we would have to rebase
   it on each upstream release.
4. **Compare.** Run the same thread tests and the step 1 benchmark under
   the fork and under imre-host.

Recommendation: do steps 1 and 2. They are cheap and tell us how much
there is to gain and whether Imre's output can be made valid. Start step 3
only if step 1 shows thread start or per-instance memory matters for real
programs. Keep imre-host's spawn behind one call either way.

## Plan after the component-model research (2026-12-08)

The research note (`research/imre-component-model-20261208/NOTE.md`, outside
this repo) recommends the component model as the base, Imre's additions as
stubbable `imre:host` WIT that mirrors the draft builtins, and WASI only
underneath. Its web-sourced facts, checked locally:

- **Confirmed:** wasmtime 48 has `-W component-model-threading` (🧵).
  wasi-sdk 34 ships `share/wasi-sysroot/experimental-coop-threads` (wasm32-wasip3),
  and its clang is 23.1. That libc's `pthread_create` imports
  `wasip3_thread_new_indirect`, `suspend`, `yield` and `resume_later`.
  `wasm/coop/check.sh` builds a C program with four pthreads, a mutex and
  joins, and runs it on stock wasmtime 48: `counter 4000`. Without the flag,
  validation fails (`context.set` immediate must be zero).
- **Gap:** the note says Imre's runtime only needs a build change.
  Ohm lists `wasm32-wasip3`, but ships no standard library for it, so the
  runtime needs `-Zbuild-std` (Ohm is a dev toolchain with rust-src).
  That is a full std and runtime build, and needs a quiet window on Aster.
  It also needed more than a build change; see "Step 1 result" below.
- **Not checked:** WASI 0.3 release dates, the subgroup vote, and other
  runtimes' status (web only).

Order, after the futex lock (84a955c1c):

1. Cooperative threads in a component: the runtime on wasm32-wasip3 with the
   coop-threads sysroot and `-Zbuild-std`, `std::thread` unchanged. The
   interpreter lock's waits become 🧵 yields through libc. Test with
   `threads.py`, `futures.py` and `lock_pingpong.py` against CPython under
   stock wasmtime 48 with `-W component-model-threading`.
   **Done (December 9):** `wasm/coop/test.sh` passes hello, threads, futures
   and lock_pingpong on both fiber backends; see "Step 1 result".
2. Keep the wasip1-threads build and imre-host as the parallel fallback.
   Don't extend it.
3. Step 1 of the prototype plan above (thread start cost, hyperfine), then the
   parallel polyfill behind `imre:host/threads`.
4. `imre:host/process` 0.2 on P3 `stream`/`future`, keeping 0.1 for p2.
5. Step 2 above (the shared-everything validity rewriter), with the result
   reported upstream.
6. No wasmtime fork unless step 3's numbers and a runtime without the
   interpreter lock both call for it.

## Step 1 result: cooperative threads in a component

`wasm/coop/build-runtime.sh` builds the runtime (std rebuilt with
`-Zbuild-std`), `wasm/coop/run.sh` compiles and runs one program, and
`wasm/coop/test.sh` checks `hello`, `threads`, `futures` and `lock_pingpong`
against CPython's stdout on the asyncify and wasmfx backends. All eight pass
under stock wasmtime 48 (`-W component-model-threading=y,component-model-async=y`).
The components use `canon thread.new-indirect`, `suspend`, `yield`,
`yield-then-resume` and `resume-later`.

What the build needed beyond `-Zbuild-std`:

- **getrandom 0.3** knows only WASI 0.1/0.2. The wasip3 build passes
  `--cfg getrandom_backend="custom"`; `imre-runtime/src/wasip3_entropy.rs`
  fills it from wasi-libc's `getentropy`.
- **libc** treats p3 like p2 (real sockets), so imre-libc-compat's socket
  stubs are p1-only now. Its p2 socket constants match the wasip3 headers.
- **The stack pointer.** `wasm-ld --cooperative-threading` keeps it in
  context slot 0, not the `__stack_pointer` global, and rejects objects that
  use the global. Code reaches it through `env.__wasm_{get,set}_stack_pointer`,
  which `component new` wires to `canon context.{get,set} i32 0`.
  - psm's shipped `wasm32.o` (under stacker) uses the global: `vendor/psm`
    adds a wasip3 object that calls the accessors (`vendor/README.md`).
  - The fiber modules switch the global: `run.sh` rewrites their import to
    the accessors. The compiler now exports `__stack_pointer` only if it
    exists.
- The compiler no longer warns that `threading.Thread` and
  `ThreadPoolExecutor` are unsupported on wasip1-threads and wasip3.

