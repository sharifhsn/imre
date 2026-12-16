# Benchmarks

The [standard library report](stdlib/README.md) tracks which imports compile and which native programs match CPython.

The [upstream Python suite](oss/README.md) measures unchanged scripts from open-source projects and tracks which other scripts Imre can compile.

The [native kernels](kernels/README.md) compare dictionary, Unicode and integer operations across Imre, CPython and optimized Rust.

The [application benchmarks](applications/README.md) compare unchanged uv, Ruff and PyPA installer code with CPython and optimized Rust references. CI publishes timings, peak memory, build times and binary sizes in `native-applications`. The older developer tool and road routing results are historical.

The [original runtime suite](runtime-suite.md) retains the inventory, Base45, Luhn, telemetry and conformance workloads for compiler diagnostics.

Run the runtime suite from the repository root on Linux.

```sh
python3.14 benchmarks/runtime_suite.py --output benchmarks/local/runtime-suite.json
```

## Generic list helpers

Compare a generic function with hand-written integer and pair versions.
The benchmark alternates the build and run order, disables the Imre cache,
and excludes one warmup pair. Each run checks the output against CPython.
The JSON contains all wall times in milliseconds, including process startup.

```sh
cargo build --release --locked -p imre-compiler -p imre-runtime
python3.14 benchmarks/generic_lists.py --compiler target/release/imre \
    --runtime target/release/libimre_runtime.a
```

## Other workloads

| Workload | What to run |
| --- | --- |
| Route planner | [Benchmark](benchmark.py), [compare two native builds](compare.py) |
| Dependency graphs | [Dependency planner](../examples/dependency_planner/README.md), [incremental planner](../examples/incremental_planner/README.md), [batch planner](../examples/batch_planner/README.md) |
| Records and file I/O | [Manifest planner](../examples/manifest_planner/README.md), [inventory reconciliation](../examples/inventory_reconciliation/README.md), [callback pipeline](../examples/record_pipeline/README.md) |
| Struct layout | [Packed points](results/2026-10-25-struct-points.md), [sparse edits](results/2026-10-25-struct-edit-density.md) |
| Developer tools | [ty memory reports](../examples/memory_report/README.md), [typing conformance](../examples/conformance_report/README.md), [uv’s Python catalog](../examples/python_catalog/README.md), [Ruff](../examples/ruff_ecosystem/README.md) |
| Codecs and numeric workloads | [Base45](../examples/base45_codec/README.md), [Luhn](../examples/luhn_checksum/README.md), [telemetry](../examples/telemetry_comparison/README.md) |

See the [profiling guide](PROFILING.md) for native profiles. The [archived benchmark guide](https://github.com/astral-experiments/imre/blob/8234cc525f4991c9cd61cd9a486def8f064964dc/benchmarks/README.md) links the original optimization studies, samples and replay instructions.
