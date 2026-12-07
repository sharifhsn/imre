# imre_fiber

`corosensei` cannot switch stacks on wasm. On wasm the runtime's
`crate::fiber` (`crates/imre-runtime/src/fiber.rs`) calls this import module
instead. Values are i64, so the ABI does not depend on pointer width.

| import (`imre_fiber`) | meaning |
| --- | --- |
| `new(arg: i64) -> i32` | suspended fiber; first resume runs `imre_fiber_entry(arg)` |
| `resume(id: i32, v: i64) -> i64` | run until `suspend` or return; first resume ignores `v` |
| `done(id: i32) -> i32` | 1 if the last resume ended by returning |
| `suspend(v: i64) -> i64` | yield `v` to this fiber's resumer, at any depth |
| `drop(id: i32)` | free; an unfinished stack is discarded without destructors |

The main program exports `imre_fiber_entry(arg: i64) -> i64`.

## Backends

- `wasmfx/imre_fiber.wat`: stack-switching proposal (`cont.new`, `resume`
  with an `on $yield` handler, `suspend`). Merge it into the program with
  `wasm-merge` (the two modules import from each other).
  **Status (2026-12-06):** `test/fiber_test.c` passes on stock wasmtime 48.0.11
  with `-W stack-switching,function-references,exceptions,gc,multi-memory`:
  yield/return, values in both directions, nesting, a suspend from 2000 frames
  deep, and 10,000 interleaved fibers with id reuse.
- Asyncify backend (binaryen `--asyncify`, plain wasmtime): not written yet.

## Known gap: shadow stacks

C and Rust keep address-taken locals on a linear-memory shadow stack
(`__stack_pointer`). Stack switching only switches the wasm value stack, so
every fiber still shares one shadow stack. The test passes because its `-O2`
bodies never touch it. Before the runtime runs on this, each fiber needs its
own shadow stack: save the resumer's `__stack_pointer`, install the fiber's
on resume, and record the fiber's on suspend.

## Run the test

```bash
. wasm/env.sh; cd wasm/fiber; mkdir -p build
F="--enable-stack-switching --enable-reference-types --enable-gc --enable-multimemory --enable-exception-handling --enable-bulk-memory --enable-sign-ext --enable-mutable-globals --enable-nontrapping-float-to-int --enable-multivalue"
$WASI_SDK/bin/clang --target=wasm32-wasip1 --sysroot=$WASI_SDK/share/wasi-sysroot -O2 -Wl,-z,stack-size=1048576 test/fiber_test.c -o build/test_main.wasm
$BINARYEN/wasm-as $F wasmfx/imre_fiber.wat -o build/imre_fiber_ss.wasm
$BINARYEN/wasm-merge $F build/test_main.wasm imre_main build/imre_fiber_ss.wasm imre_fiber -o build/test_ss.wasm
$WASMTIME run -C cache=n -W stack-switching=y,function-references=y,exceptions=y,gc=y,multi-memory=y build/test_ss.wasm
```
