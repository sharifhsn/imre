# Address checks for the Linux compatibility suite

Use [the iteration policy](../iteration.md) to choose the next check.
Start an ordinary frontend change with one affected program and one
unchanged client. Keep sanitizer work separate at integration. Run the
affected sanitizer path immediately when ownership, layout, ABI, FFI,
allocation, lifetimes, raw pointers, code generation safety or suspected
memory corruption are involved.

## How to reproduce the control

The host was x86-64 Linux with CPython 3.14.5, Clang 18 and Rust 1.101.0.
Use a separate target directory for the instrumented runtime. The
explicit target keeps sanitizer flags off host build scripts. The
unstable sanitizer switch uses a command-local bootstrap override.
Normal builds and the toolchain pin stay on stable Rust.

```sh
set -eu
root=$(mktemp -d)
host=x86_64-unknown-linux-gnu
export CARGO_PROFILE_DEV_DEBUG=0
cargo +1.101.0 build --locked -j1 -p imre-compiler -p imre-runtime
RUSTC_BOOTSTRAP=1 CARGO_INCREMENTAL=0 \
  RUSTFLAGS='-Zsanitizer=address -Cforce-frame-pointers=yes' \
  cargo +1.101.0 build --locked -j1 -p imre-runtime \
    --features corosensei/sanitizer --target "$host" --target-dir "$root"
normal=${CARGO_TARGET_DIR:-target}/debug
instrumented="$root/$host/debug/libimre_runtime.a"
python3.14 -IB tests/address_controls.py --compiler "$normal/imre" \
  --clang "$(command -v clang-18)" --ordinary "$normal/libimre_runtime.a" \
  --instrumented "$instrumented" --out "$root/control.jsonl"
```

The [control](../../tests/address_controls.py) links the same C source
with Clang ASan to each archive. It supplies valid UTF-8 storage and
a caller-owned end pointer to `imre_decode_scalars`. Clean runs must
observe an unchanged pointer. Marking the eight-byte slot with the ASan
poison API leaves the C caller and the ordinary archive silent. The
instrumented Rust read must produce the expected use-after-poison report
and nonzero exit. This is an intentional instrumentation check. It
does not demonstrate a memory bug in the workload.

[Control 1](control1.jsonl) passed in 37.574 seconds after a separate
273.028 second runtime build. Both generated source functions carried
`sanitize_address`. Five of 23 total LLVM definitions had the attribute.
[Archive evidence](control1-coverage.jsonl) records 16 Imre runtime
object files with references to each of the eight-byte load and store
report functions, compared with zero in the ordinary archive. The
target build covered the Rust runtime and its target Rust dependencies.
Prebuilt Rust standard libraries, other native libraries, the compiler
process and unattributed LLVM helpers have no coverage claim.
LeakSanitizer cannot operate under this host's ptrace restriction.
All successful ASan workloads here used `detect_leaks=0`.

## Separate selection and costs

| Stage | Programs | Native matches | Checker rejections | Unselected in that run | ASan build and execution seconds |
| --- | ---: | ---: | ---: | ---: | ---: |
| [First targeted runs](first-address.jsonl), ordinary runtime | 29 | 19 | 10 | 142 | 112.602 |
| [Integration](selected-address.jsonl), instrumented runtime | 43 | 29 | 14 | 312 | 374.998 |
| [Additional capture case](expanded-address.jsonl), instrumented runtime | 1 | 1 | 0 | 54 | 6.679 |

Seconds sum the individual ASan compilation and execution phases.
The jobs used different program mixes and experienced different load.
These sums do not measure end-to-end latency or incremental cost of
instrumenting Rust. Selections and deferrals are recorded by name.
The additional case, `nonlocal_write`, belonged to the 312 initially
deferred cases. The integrated selection therefore covered 44 distinct
programs out of 355, with 311 deferred for ASan. The 14 rejections
were checked with both frontends and CPython and did not run natively.

The [entry matrix](compatibility-matrix.jsonl) adds 31 tokenize and
11 Black grammar cases with the same instrumented runtime. Each also
ran at O0, O3 and plain-native O3 with the ordinary archive. The matrix
retains the six client build failures separately.

## Time through the first verdict

Each row uses a monotonic clock from applying the source edit through
the first O0 result and then the client diagnostic. It includes formatting,
incremental compilation and freezing the paired tools. The packaging
entry used the real native build driver. Click used its diagnostic checker.

| Change | First O0 program | Seconds to O0 | Seconds through client |
| --- | --- | ---: | ---: |
| Boxed boolean identity | direct | 159.96 | 214.47 |
| Eager alias arguments | typed_record | 54.68 | 71.55 |
| Read-only sequence forwarding | local | 119.35 | 164.39 |
| Shared scalar captures | method | 91.07 | 128.95 |
| Immediate field projection | nested_assign | 97.49 | 135.87 |
| Default scalar formatting | method | 56.53 | 90.26 |

[Raw timings](compatibility-edits.jsonl) retain the compiler and pilot
hashes and first changed client diagnostic. These are different stimuli.
The [balanced edit experiment](../iteration.md#editing-rust-through-the-first-verdict)
used the same controlled fault for both workflows. Across four pairs the median difference between full completion and
the focused cutoff was 20.823 seconds. Within the same full build the
median wait after the decisive O0 result was 18.051 seconds.
The original sanitizer stage in that experiment used an ordinary archive.
