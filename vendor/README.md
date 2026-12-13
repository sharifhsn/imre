# Vendored crates

- [`cilly/`](cilly/) contains the .NET emitter and runtime profile from
  [Sharif’s Cilly fork](https://github.com/sharifhsn/cilly), based on
  `45c147b` with stable Rust support and the `LdElemAddr` operation for
  typed records. The sources retain their MIT and Apache 2.0 licenses.
- `psm/`: psm 0.1.32 from crates.io, unchanged except for
  `src/arch/wasm32_coop.s` and `.o` and one line in `build.rs` that picks them
  for `wasm32-wasip3`. wasi-sdk 34's experimental-coop-threads sysroot links
  with `wasm-ld --cooperative-threading`, which keeps the stack pointer in a
  thread context slot and rejects objects that use the `__stack_pointer`
  global; psm's shipped `wasm32.o` does. The coop object calls the linker's
  `__wasm_get_stack_pointer`/`__wasm_set_stack_pointer` instead. Drop this
  when psm ships the same.
