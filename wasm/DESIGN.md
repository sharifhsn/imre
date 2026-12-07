# Imre on wasm32-wasip1: design

Approved direction (Sharif, 2026-12-06): **one runtime, small target modules.**
wasm32 is another LLVM target, like x86_64 and aarch64. .NET stays a separate
opt-in backend (`managed-dotnet`). There is no forked runtime. The aim is a
diff upstream could plausibly accept.

## The 64-bit word stays 64 bits

Every Imre value is a 64-bit tagged word: an inline small integer in
[-2^62, 2^62), or a pointer with low-bit tags (BigInt, union members on
8-aligned allocations). Generated IR passes every handle, length and index as
`i64` and uses `ptrtoint .. to i64` / `inttoptr i64 ..` (39 sites).

So on wasm32 the word does **not** shrink. `crate::Word` (`lib.rs`) is:

- `usize` on 64-bit targets, so native code and native ABI are unchanged;
- `u64` on 32-bit targets, with pointers zero-extended into it.

Allocation alignment stays >= 8, so the tag bits still work. The
`size_of::<usize>() == 8` assertion became `size_of::<Word>() == 8`.

## Measured scope (upstream c5e6864)

| boundary | count | wasm32 consequence |
| --- | --- | --- |
| `extern "C"` runtime functions | 1,410 | — |
| … whose Rust signature uses `usize` | 820 | IR declares `i64`; `usize` is i32 on wasm32, so wasm-ld would produce signature-mismatch traps. Must become `Word`. |
| IR declarations by param type | 1,452 `ptr`, 730 `i64`, 342 `i32` | `ptr` is fine on both. |
| `usize` in the runtime overall | 5,597 | Most are internal lengths and indices; only word and ABI uses change. |
| codegen literal struct types | `{i64,i64}` ×17, `{i64,i1}` ×10, `{i64,i64,i64,ptr}` ×9 (ReadSpan), `{ptr,i64}` ×8 (StringPart), … | The runtime side must declare `i64` fields as `Word`/`u64`. Then C layout rules match LLVM's on every target. |
| byte-offset GEPs into runtime structs | 0 found | The `i8` GEPs index text data, not object headers. |

Layout assertions that fire on wasm32: `lib.rs` (Word, Int), `records.rs:213`
Header 16, `objects.rs:898` StringPart 16, `unions.rs:11`,
`extensions/handles.rs:19`, `files.rs:1168` InlineLine 32,
`os/stat_result.rs:74`, `records/tuples.rs:99`, `regexes.rs:320`.
Rule for each: a struct shared with generated code uses `Word` for its `i64`
fields, which keeps the asserted size. Runtime-only structs keep pointer
fields and get a target-dependent assertion.

## Target modules (inside imre-runtime, cfg-gated)

- `fiber.rs`: `corosensei` on native; on wasm the `imre_fiber` import ABI
  (see `wasm/fiber/README.md`). The stack-switching backend passes its
  conformance test on wasmtime 48. Still to do: a per-fiber shadow stack.
- `os_unix.rs`: `std::os::unix::{ffi, fs}` on Unix; on WASI the same traits
  built on `std::os::wasi`. The WASI build needs `RUSTC_BOOTSTRAP=1` for
  `wasi_ext` (`dev`/`ino`/`nlink`).
- `imre-libc-compat` (separate crate, the one exception): the `libc` crate,
  plus Linux-valued socket, process and signal items with ENOSYS functions on
  WASI. It's a crate because about 200 files call `libc::...` directly, and
  a renamed dependency covers them all without touching those files. The
  alternative is a `use crate::sys::libc;` line in each.
- Still to come: signals and subprocess gated off on WASI, the
  `tm_gmtoff`/stat time-field accessors, and sockets raising `OSError`.

## Phases

1. Done: `Word`, the fiber ABI, `os_unix`, and libc compat. Native is unchanged.
2. Make `Int`/handles `Word`-typed internally (the lib.rs cascade, now 262
   errors).
3. Mechanically change `usize` to `Word` in all 820 `extern "C"` signatures,
   including `*const usize` word arrays. On native this is an alias no-op.
4. Shared repr(C) structs: `Word` fields; restate the assertions.
5. Gate signals, processes and sockets; fix the field accessors.
6. Link `hello.py` with wasi-sdk, merge the fiber module, run it under wasmtime.
7. Per-fiber shadow stacks; an Asyncify backend for wasmtime without the
   stack-switching proposal.
