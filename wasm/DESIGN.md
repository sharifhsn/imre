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

Inside the runtime, `usize` used to mean two things: a value word and a
length. On wasm32 only lengths, indices and addresses may narrow, so the type
is decided where each item is defined, by what it carries:

- A value word is `Word`: `Int`, `OwnedWord`, `Words`, record and tuple slots
  (payloads are `*const Word`), dictionary and set keys and values, repr and
  equality state, and the helpers that decode Python ints (`c_int`,
  `SliceIndices`, ...). Callers then line up without conversions.
- A length, index, count or byte offset stays `usize`.

Conversions are few and named:

- A pointer becomes a word with `ptr as Word`, and a word becomes a pointer
  with `word as *const T`. Both are plain casts, legal at any integer width.
- A length is widened with `len as Word`, which is lossless.
- `Word` to `usize` goes only through `crate::usize_of`. It is the identity on
  64-bit targets. On 32-bit targets it saturates to `usize::MAX`, which is
  what a negative sentinel or oversized index already is on 64-bit, so bounds
  checks reject it the same way. Truncation could have made it valid.
- Exported functions convert a length parameter once, at entry.
- Descriptor lengths are read through `RecordDescriptor::len()`.
- There are no `as usize` casts on a `Word`.

`wasm/tools/abi_words.py` retypes the exported `extern "C" fn` signatures to
`Word`, because generated code passes every integer as `i64`. `extern "C" { }`
import blocks keep `usize`: they declare libc and the runtime's own C helpers,
where `size_t` really is pointer-sized. A struct shared with generated code
matches its IR type field for field: `i64` becomes `Word` and `ptr` stays a
pointer. That makes Rust's `repr(C)` layout equal LLVM's on every target.

Checks:

- `wasm/check.sh` type-checks wasm32.
- Native must be unchanged: `cargo check` and the runtime's unit tests (577
  pass).
- `cargo clippy --target wasm32-wasip1 -W clippy::cast_possible_truncation`
  lists every remaining `u64 as usize` cast for review.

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

Layouts no assertion caught, found by running asyncio on wasm (2026-12-07):
- Compiler-emitted constants and cursors whose `i64` fields the runtime read
  as `usize`: `RecordDescriptor` `{ i64, ptr, ptr }`, `RecordSemantics`,
  `RecordField`, json `Schema`/`Field`, `NamedDescriptor`, `CoroutineTarget`,
  `ReadSpan`, `BinaryRead`, `SequenceLayout`, `ByteOutputCursor`,
  `PassFdsConfig` and the cache capacity (now `i64`, where negative means
  unbounded). All such fields are now `Word` (or `i64`); pointer fields
  (`ListAppendWindow`'s `[3 x ptr]`, `ReadSpan.data`, ...) stay pointers. The remaining
  `repr(C)` `usize` fields are CPython's `Py_ssize_t` and runtime-only data.
- Record allocation sized payload slots with `size_of::<usize>()`, so wasm32
  records were half their size, and batched records sat at 4-byte offsets.
  Slots are `Word` everywhere now. Code that views a tuple's fields as a
  slice of pointers reads them as words instead.

## Target modules (inside imre-runtime, cfg-gated)

- `fiber.rs`: `corosensei` on native; on wasm the `imre_fiber` import ABI
  (see `wasm/fiber/README.md`). The stack-switching backend passes its
  conformance test on wasmtime 48, as does the Asyncify backend; each fiber
  has its own shadow stack.
- `os_unix.rs`: `std::os::unix::{ffi, fs}` on Unix; on WASI the same traits
  built on `std::os::wasi`.
- **The wasm32 runtime requires nightly Rust.** It uses std's unstable
  `wasi_ext` (`dev`/`ino`/`nlink`), so `wasm/env.sh` pins
  `WASI_TOOLCHAIN=nightly-2026-12-01` and the scripts build the runtime with
  `cargo +$WASI_TOOLCHAIN`. The compiler and every native build stay on the
  stable toolchain from `rust-toolchain.toml`, unchanged.
- `imre-libc-compat` (separate crate, the one exception): the `libc` crate,
  plus Linux-valued socket, process and signal items with ENOSYS functions on
  WASI. It's a crate because about 200 files call `libc::...` directly, and
  a renamed dependency covers them all without touching those files. The
  alternative is a `use crate::sys::libc;` line in each.
  **Open question for upstream review:** is the renamed dependency
  acceptable, or should the compat items move into `imre-runtime` with a
  per-file import? The renamed dependency is the smaller diff, so it stays
  until review asks otherwise.
- `os_unix::process`: on WASI `Command::spawn` reports `Unsupported`
  (raised as `OSError`). `pre_exec`, child pipe descriptors and streams built
  from descriptors exist only so the Unix code compiles; with no child they are
  never used. Startup skips the SIGPIPE/SIGXFSZ setup, since WASI has no signals.
- Sockets fail with `ENOSYS` through the compat crate on wasm32-wasip1; on
  wasm32-wasip2 they go through wasi:sockets. `ssl` stays Unix-only.

## Optional parts

Tables and code that most programs never use live in their own crates, each
exporting one `#[no_mangle]` static:

| crate | static | what needs it |
| --- | --- | --- |
| `imre-opt-names` | `IMRE_OPT_NAMES` | the `namereplace` error handler (Unicode names) |
| `imre-opt-cjk` | `IMRE_OPT_CJK` | the Shift JIS, EUC-JP and Big5 codecs |
| `imre-opt-normalization` | `IMRE_OPT_NORMALIZATION` | `unicodedata.normalize`, the IDNA codec |
| `imre-opt-parser` | `IMRE_OPT_PARSER` | multi-line call anchors in tracebacks (Ruff's parser) |

On wasm the runtime refers to each static weakly (`imre-runtime/src/optional.rs`,
`#[linkage = "extern_weak"]`), so the linker leaves the crate out and the
reference reads as null. The compiler forces a part in with
`-Wl,--undefined=IMRE_OPT_*` when the program's imports or string literals
name a use of it (`imre-compiler/src/wasm_parts.rs`). A use the sources do
not name, such as an encoding name built at run time, raises instead:
`LookupError` for a codec, `NotImplementedError` for normalization. Pass the
flag with `-C link-arg=` to link a part regardless. Native builds reference
every part directly. The runtime is built without LTO so each crate stays a
separate archive member the linker can drop.

The case-mapping property tables (`Cased`, `Lowercase`, `Uppercase`,
`Case_Ignorable`) are generated as sorted ranges by `imre-runtime/build.rs`
instead of being built from `regex-syntax` at run time, which removed
`regex-syntax` from programs that do not use `re`.

Shipped modules carry no DWARF: the compiler links with `--strip-debug`
unless given `-C strip=none`.

## Unsupported on WASI

WASI has no processes, signals, sockets, threads (on wasm32-wasip1), terminals,
users, file owners or permission bits. The runtime compiles the modules that
need them, but nothing in them may appear to work:

- System calls fail with `ENOSYS`, raised as `OSError`. This covers spawn,
  `fork`/`exec*`/`wait*`, `kill`, `pipe`, `dup2`, sessions and process groups,
  `sigaction`/`signal`, every socket call, `chmod`/`chown`, `getgroups` and
  the `set*id` family.
- `os.getuid`/`geteuid`/`getgid`/`getegid` and `os.umask` raise
  `OSError(ENOSYS)` on WASI rather than report an identity or mask. The
  compat crate no longer defines `getuid`, `umask` and the like, so the runtime
  cannot fall back to them.
- `shutil.copymode`/`copystat`, and `copy`/`copy2`/`copytree`, which call
  them, raise `OSError(ENOSYS)`: there are no permission bits to copy.
  `shutil.copyfile` works.

Values that remain, and why:

- `stat` results: `st_mode` holds only the file-type bits (directory, regular
  file, symlink, ...), and the permission bits are 0. `st_uid` and `st_gid`
  are 0. That is what wasi-libc's own `stat` reports. The fields have to exist,
  and the type bits are real; `S_ISDIR` and its relatives rely on them. The
  build warning flags `.st_mode`, `.st_uid` and `.st_gid`.
- The `mode` argument of `mkdir`/`open`/`mkdtemp` is ignored, as wasi-libc's
  `mkdir` and `open` ignore it. Failing every `os.mkdir(path, 0o755)` would
  break ordinary programs.
- Raw open flags: only `O_NOFOLLOW` is accepted, and only alongside an
  exclusive create, which never follows a symlink. Any other flag panics as a
  runtime bug.

The table is `crates/imre-compiler/src/wasi_support.rs`.

- `UNSUPPORTED` lists:
  - whole modules: `subprocess`, `multiprocessing`, `signal`, `socket`, `ssl`,
    `pty`, `termios`, `pwd`, `grp` and `resource`;
  - single functions: `os.fork`, the `os.exec*`/`spawn*`/`wait*` family,
    `os.system`/`popen`, `os.kill`, `os.pipe`, `os.dup2`,
    `os.chmod`/`chown`/`umask`, `os.getuid` and its relatives, the `shutil`
    copy functions above, `threading.Thread`, the `concurrent.futures`
    executors, and more.
- `UNSUPPORTED_ATTRIBUTES` lists `st_uid`, `st_gid`, `st_mode`, and
  `.chmod`/`.lchmod` on any object.

`imre build --target wasm32-wasi*` prints one warning for each use in the
program's own sources, and the build still succeeds:

    warning: prog.py:4:8: `subprocess` is not supported on wasm32-wasip1 (WASI cannot start processes); operations that need it raise OSError

The check is syntactic. It sees imports, `from` imports and `module.attr` uses,
including through `import x as y`, plus the attribute names above on any
object. It does not see modules reached dynamically. Upstream's compiler
already refuses some of these APIs in typed programs (for example
`signal.signal` and `os.kill` need the general-purpose runtime). The warning
names them anyway.

Known limitations on wasm32:

- CPython-style extensions (`extensions`) are compiled out on WASI. They keep
  tagged ints in pointer-sized handles, and WASI cannot load native code. The
  driver refuses a WASI build that links an extension archive: "CPython-style
  extension modules are not supported on WASI".
- Files and zips over 4 GiB:
  - Disk `seek`/`tell` results and zip member sizes and offsets reach Python
    as `u64` (`Int::from_u64`), so they no longer wrap.
  - In-memory positions (`BytesIO`, the seekable buffer) saturate. A position
    past the address space is past the end of any buffer. Writing there raises
    MemoryError.
  - Zip and decompression read limits saturate before taking the minimum with
    the in-memory length.
  - The rest of the clippy truncation audit is in-memory ids, indices, chunk
    deltas bounded by buffer sizes, values range-checked first (the SHAKE
    length is < 2^29), and uid/gid values (32-bit).
- `regexes::Match` is 32 bytes on wasm32, larger than a `MappingIterator`
  (20 bytes) with 32-bit pointers. On wasm32 the 64-bit assertion is replaced
  by one that checks object storage stays 48 bytes, as on 64-bit targets. So
  objects do not grow.

## Phases

1. Done: `Word`, the fiber ABI, `os_unix`, and libc compat. Native is unchanged.
2. Done: `Int`/handles and every value-carrying internal type are `Word`.
3. Done: `usize` -> `Word` in the `extern "C"` signatures and word arrays.
4. Done: shared repr(C) structs use `Word` fields; descriptors are align(8).
5. Done: signals, processes and sockets; field accessors. `imre-runtime`
   type-checks for wasm32-wasip1 (2026-12-07).
6. Done: `wasm/hello.sh` links a program with wasi-sdk, merges the fiber
   module and runs it under wasmtime. `examples/hello.py` (ints, bigints,
   generators) and `examples/fibers.py` (asyncio TaskGroup, so the runtime's
   own fibers and per-fiber shadow stacks) print the same as CPython on both
   backends, with the debug runtime.
7. Done: per-fiber shadow stacks, and an Asyncify backend for wasmtime
   without the stack-switching proposal (`wasm/fiber/`).
