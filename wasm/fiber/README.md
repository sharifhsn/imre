# imre_fiber

`corosensei` cannot switch stacks on wasm. On wasm the runtime's
`crate::fiber` (`crates/imre-runtime/src/fiber.rs`) calls this import module
instead. Values are i64, so the ABI does not depend on pointer width.

| import (`imre_fiber`) | meaning |
| --- | --- |
| `new(arg: i64, stack: i64, size: i64) -> i32` | suspended fiber that owns the region `[stack, stack+size)`; first resume runs `imre_fiber_entry(arg)` |
| `resume(id: i32, v: i64) -> i64` | run until `suspend` or return; first resume ignores `v` |
| `done(id: i32) -> i32` | 1 if the last resume ended by returning |
| `suspend(v: i64) -> i64` | yield `v` to this fiber's resumer, at any depth |
| `drop(id: i32)` | free; an unfinished stack is discarded without destructors |

The main program exports `imre_fiber_entry(arg: i64) -> i64` and
`__stack_pointer` (link with `-Wl,--export=__stack_pointer`).

The region is 16-byte aligned memory owned by the caller until `drop`. It is
the fiber's shadow stack: C and Rust keep address-taken locals in linear
memory at `__stack_pointer`, which neither backend switches on its own, so
`resume` installs the fiber's stack pointer and restores the resumer's when
the fiber yields or returns. The Asyncify backend also keeps the fiber's
state and its save area in the lowest quarter of the region and needs one;
the stack-switching backend accepts `stack = 0` to share the resumer's stack
(only safe for bodies that never use it). Values are i64, so the ABI does not
depend on pointer width.

## Backends

Both pass `test/fiber_test.c` on stock wasmtime 48.0.11 (2026-12-07):
yield/return, values in both directions, nesting, a suspend from 2000 frames
deep, 10,000 interleaved fibers, dropping an unfinished fiber, and two
interleaved fibers that each keep an address-taken buffer across suspends.
That last check fails when the fibers share one shadow stack.

- `wasmfx/imre_fiber.wat`: stack-switching proposal (`cont.new`, `resume`
  with an `on $yield` handler, `suspend`). Merge it into the program with
  `wasm-merge` (the two modules import from each other). Runs with
  `-W stack-switching,function-references,exceptions,gc,multi-memory`.
- `asyncify/imre_fiber.wat`: binaryen Asyncify, for engines without stack
  switching (plain `wasmtime run`). Only `suspend` is an Asyncify import.
  A fiber runs nested inside its resumer: `resume` calls the entry, or
  rewinds it, and a `suspend` unwinds the fiber back to that call. The
  program is instrumented with
  `wasm-opt --asyncify --pass-arg=asyncify-imports@imre_fiber.suspend` and
  then merged with the module (`asyncify/build.sh`). Asyncify makes the code
  larger and slower wherever a suspend is reachable, including indirect calls.

## Run the test

```bash
wasm/fiber/run-test.sh wasmfx
wasm/fiber/run-test.sh asyncify
```
