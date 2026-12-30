# Stable allocator and Rust recovery checkpoint

## Tool selection

The stable [distribution manifest](https://static.rust-lang.org/dist/channel-rust-stable.toml)
checked on 2026-12-29 identified Rust **1.101.0**, dated 2026-12-24.
Its SHA-256 was
`b750ac42a1da37e4f7cb272b27926dccfd7832a5c502ec5706a4bb9c6e1f441f`.
The channel URL moves. Recover by the explicit version in
[rust-toolchain.toml](../../rust-toolchain.toml), never by following a
later channel update. The old repository pin was 1.98.1 and the private
compiler builds used the installed override 1.100.1.

| Tool | Verified on x86_64-unknown-linux-gnu |
|---|---|
| rustc 1.101.0 | `4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25`, LLVM 23.1.8 |
| Cargo 1.101.0 | `6b5fa4792519f6f5da5af5cc67d7f00ae8170532` |
| Components | rustfmt 1.12.0, Clippy 0.1.101 |
| Native code generation | Clang 18.1.8 |
| Python oracle | CPython 3.14.5 |

All five workspace crates inherit `rust-version = "1.101"`. The workspace
and lockfile still use the pinned Ruff revision. The only dependency
edge removed from Cargo.lock is the runtime's direct allocator-api2
dependency. The compiler's transitive dependency through hashbrown 0.17.1
and Ruff remains. Locked isolated runtime resolution no longer includes
allocator-api2. All six workflow files were inspected. The build workflows
invoke Cargo through rustup without a competing version pin. No hosted
workflow run was requested.

## Allocation contract

[Eight source probes per toolchain](rust-allocator-apis.jsonl) compiled
individually under 1.100.1 and 1.101.0. Both accepted the stable allocator
trait, allocator-parameterized Box, raw conversion in both directions,
infallible new_in and the tested Vec operation. Both rejected
`Box::try_new`, `Box::try_new_uninit_in` and `Arc::new_in` with E0658.
The runtime keeps the ability to translate an allocation refusal into a
Python error. Replacing those calls with infallible allocation would
change that contract.

* [fallible_box.rs](../../crates/imre-runtime/src/fallible_box.rs) owns the
  compatibility boundary. Request the exact layout through the stable
  trait, transfer the original allocator and unique allocation once to a
  box of MaybeUninit, and initialize with Box::write. A zero-sized type
  needs an aligned, non-null pointer. A refused allocation drops the
  original value normally. Tests exercise refusal, exact matching
  allocator and over-aligned storage including zero-sized values.
* [shared.rs](../../crates/imre-runtime/src/shared.rs) uses the standard
  zero-sized SlotAlloc. The alignment and reported sizes, payload offset,
  spare-slot policy and weak lifetime remain unchanged. The ABI test checks
  that the allocator adds no data and both the slot and owner still fit
  one word. The C view and weak observer mechanism retain their existing
  ownership model. The mapping table now receives a standard Box directly.
* `signals.rs` and `objects/sequences.rs` use the new atomic method name
  `try_update`. The ordering and update closures stay the same.
* [Storage selection](../allocation-policy.md) is a separate design goal.
  This checkpoint performs no escape-driven backend selection and carries
  no claim of improved runtime speed.

## Recovery and checks

Use a clean checkout of the exact private integration commit. Keep the
old Cargo target available or frozen separately. Clear any old toolchain
override. The example uses an absolute target path and the exact locked
dependencies. Add `--offline` once those dependencies are available.

```sh
unset RUSTUP_TOOLCHAIN
rustup toolchain install 1.101.0 --profile minimal --component rustfmt,clippy
rustc -Vv
cargo -Vv
export CARGO_TARGET_DIR="$PWD/target101"
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
cargo metadata --locked --no-deps --format-version=1
cargo tree --workspace --locked -i allocator-api2
cargo tree --locked -p imre-runtime
cargo build --locked -j1 -p imre-runtime -p imre-compiler
cargo test --locked -j1 -p imre-runtime --lib -- --test-threads=1
cargo test --locked -j1 -p imre-compiler --lib -- --test-threads=2
```

For the native gates, supply the two artifacts from the same build.
Use the [real package commands](../real-cli.md) and pinned wheels. Use
the exact binary digests in the evidence to distinguish tested artifacts
from a fresh build. Absolute directories and build paths can affect
artifact digests.

## Verification on the frozen pair

The [matrix](pin-matrix.jsonl) includes source, tool and wheel hashes
along with the diagnostics and the CPython and native counts. The
runtime library passed 478 tests. The compiler library passed 708
with one ignored by default. A stale list of eight prior failures
initially selected only six tests. After resolving both renamed tests
the complete eight passed by exact name, then the entire library ran.

The ignored slice-sum validator requires the original fixture under the
compiler's build-time source directory. Its first explicit invocation
looked in the frozen build directory, where the fixture was missing.
After restoring the identical private blob there, both ordinary
variants agreed with CPython on all 1,512 inputs. The deliberately
incorrect variants differed on 35 and 1,115 inputs. The second count
includes 721 differences in cleanup alone. See [slice validation](pin-slice.json).

```sh
export IMRE_RUNTIME="$CARGO_TARGET_DIR/debug/libimre_runtime.a"
export CLANG=clang-18
# The test runs python3 from PATH. Use CPython 3.14.5.
cargo +1.101.0 test --locked --offline -j1 -p imre-compiler --lib -- \
  --ignored --exact slice_sum_validation::bounded_slice_sums --nocapture
```

For tokenize and Black grammar, O0, O3, plain-native O3 and ASan O0
produced 168 matches. The first sanitizer attempt produced 42 fatal
LeakSanitizer infrastructure errors in this traced VM. Repeating with
`ASAN_OPTIONS=detect_leaks=0:halt_on_error=1` allowed address checking.
This provides no evidence of leak freedom. The repository-wide format
check still found the same pre-existing differences on the prior and
current Rust versions. Formatting was restricted to edited hunks.

### Canary recovery

The [canary replay](pin-canary.json) used the same frozen dev compiler
and dev runtime as the gate matrix. The older control was a recovered
build from `2c7bd34f6029b23ada85add130d0ffe0267473a8`. The prior
control and interpreter artifact set differs from the original timing
run. The comparison is semantic. No new speed estimate or collector
overhead follows from these runs.

The unchanged manifest, reference, independent audit, lifecycle CSV
and ASan result all matched the archived files byte for byte. All 24
arms agreed on the 102,400-row workload, including the 11,354,053-byte
report. At 0%, 25% and 100% density the weak-observer run followed
105,600 objects per input, with 0, 26,400 and 105,600 nodes in cycles.
All three had zero remaining after forced collection. All six
sanitizer configurations passed with leak detection disabled.

Use the [benchmark instructions](../../benchmarks/diagnostic_report/README.md)
with the same pinned wheel and 3,200 pages. Substitute the paired tools
and run `reference build gate lifecycle sanitize` with `--trials 1`.
For freshly built tools, record their SHA-256 digests in a new first
JSON line as `compiler` and `runtime`. Keep the published matrix intact.

```sh
"$CP" -IB tests/generalization_canary.py "$out" "$matrix"
```

### Lint findings on this frozen source

The Linux workspace lint command stopped after five compiler-library
diagnostics. A separate run with `--exclude imre-compiler --keep-going`
found eleven runtime diagnostics and two additional test issues.
[Locations and raw log hashes](pin-lint.json) include the normalized
errors for both runs. These gates are open at this snapshot. The findings
include operations whose safety comments belong immediately at the
unsafe block, API modernization and helper signatures. The private
integration branch itself does not trigger the upstream main push
workflow. No hosted CI or cross-platform result is claimed.

```sh
cargo +1.101.0 fmt --all --check
cargo +1.101.0 clippy --workspace --all-targets --locked --offline -j1 -- -D warnings
cargo +1.101.0 clippy --workspace --exclude imre-compiler --all-targets \
  --locked --offline -j1 --keep-going -- -D warnings
```
