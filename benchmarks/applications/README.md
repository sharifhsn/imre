# Application benchmarks

## Native upstream programs

On Linux with CPython 3.14.5, Clang 18 and the repository's Rust toolchain, run

```sh
cargo build --release --locked -p imre-compiler -p imre-runtime-jemalloc
python3.14 benchmarks/applications/upstream.py \
  --compiler target/release/imre --runtime target/release/libimre_runtime_jemalloc.a \
  --clang clang-18 --output upstream.json
```

CI publishes the results in the `native-applications` artifact and links Imre
with the jemalloc runtime. Imre and CPython use the same pinned upstream source. Every engine must pass
the controls and produce the expected output on every run. A missing dependency,
compilation error or output mismatch stops the benchmark.

- **Ruff** runs the original `conformance.py` CLI. The runner reconstructs the
  group list from the 146 archived filenames. Each engine reads the suite
  and launches two identical replay scripts to read saved ty diagnostics.
  It checks the unchanged report first, then times the changed GitHub report
  including all 109,259 bytes on stdout. This excludes type checking.
- **PyPA installer** calls `WheelFile.validate_record()` on the pip 26.1.1
  wheel bundled with CPython 3.14.5. Use `--wheel` to specify another copy.
  All engines must identify a damaged member before verifying the original.
- **uv** runs the unchanged CPython download finder and renderer with an
  offline client. All runs read the same uncompressed release index
  of 58,721 artifacts. The runner checks an empty index first, then removes
  the previous output and verifies the 3,440,812-byte JSON file after each
  run. Network access, decompression and the other Python finders are outside
  the measurement. The Rust reference streams rows, caches normalized target
  information and discards lower-priority builds as it goes.

For uv, the same Rust binary also runs with `--grouped`. Like the Python
finder, it reads the entire index, normalizes each candidate independently
and groups candidates by version before selecting winners. It formats the
download keys passed to disabled debug calls. Both Rust modes use typed
JSON records, compute priorities during normalization and share a renderer.
The extra run shows how the selection algorithm and eager key formatting
affect time and memory. The JSON records it as `rust_grouped`. Only the
streaming Rust run counts toward the performance goal.

After those measurements, a separate comparison alternates the
[typed streaming Python port](../../examples/python_catalog/README.md)
compiled with Imre and the streaming Rust reference. Both process the
same plain index and must match the same empty and full output checks.
The `streaming_port` results include wall time and peak RSS. They help
distinguish the cost of retaining and grouping candidates from the cost
of executing a streaming algorithm. Only unchanged uv is scored.

The runner verifies source and fixture hashes, builds each Rust reference with
`cargo build --locked --release`, and times one Imre build with `--no-cache
--opt-level 3 --reachable-only`. Build time excludes compiling the toolchain
and runtime. Binary sizes include any debug information left by the build.

The runner pins the CLI processes to one CPU (`--cpu` to choose). A small
Linux launcher records peak RSS with `wait4` on a discarded warmup, then
measures wall time from spawn to exit on fresh processes. CPython can cache
imported modules. Twelve samples per engine cover all six orders of the
three primary engines twice. For uv, each of the four runs occupies each
position three times. The JSON records raw times, medians, RSS in KiB and
build identities.
Each application meets the goal if its median is at least 5× faster than
CPython and takes at most 1.5× the Rust time. Misses are reported individually.

## Streaming reductions

Add `--streams` to the command above to include two small Python programs
written for this suite. CI includes them in the same artifact under `streams`.
They use generator expressions on ordinary UTF-8 files. The runner repeats
each pinned input to measure peak RSS at two sizes, then times the larger file.
Input preparation is outside the measurement.

- [Diagnostics](diagnostics.py) parses a JSON object per line and counts
  major findings. The runner serializes all 1,201 complete ty records from
  Ruff's archived `changed-github/new.json` as compact NDJSON. It uses
  20 copies for the small file and 160 for the large one. Of 192,160
  findings, 188,800 are major. [Rust](diagnostics.rs) reuses a line buffer
  and deserializes just the severity with Serde.
- [FASTQ](fastq.py) counts G and C bases in the sequence lines of four-line
  records. The Python generator checks each character. Using `str.count`
  can be substantially faster on CPython. [Rust](fastq.rs) checks the
  bytes of each sequence in a reusable UTF-8 line buffer. The runner
  uses one copy and eight copies of vg's `sim.fq`. The larger
  file contains 160,000 reads and 10,875,520 G or C bases. The runner
  uses the [OSS suite](../oss/workloads.toml) pin and cache and downloads
  the file on a cache miss. Pass `--fastq /path/to/sim.fq` for offline use.
  Both paths verify the same SHA-256.

Each engine must return zero for empty input and reject malformed JSON
in an unused field or invalid UTF-8 on a skipped FASTQ line. Every measured
run checks the exact count. Each stream has four advisory goals.

| Metric | Target |
| --- | --- |
| Median speedup over CPython | ≥10× |
| Median time relative to Rust | ≤1.5× |
| Peak RSS relative to Rust | ≤8 MiB extra |
| Increase in Imre peak RSS on 8× the input | ≤2 MiB |

## Historical workloads

Each CLI starts a fresh process, reads its inputs and writes its result. Imre and CPython run the same Python source. The Rust references implement the same workloads.

| Workload | Input and output checked on every timed run |
| --- | --- |
| uv download catalog | Select builds from 58,721 release artifacts. Compare all 3,440,812 bytes of the catalog with uv’s original Python script, which is also timed separately. |
| Source search | Read 1,956 Rust files from Ruff and print the line numbers containing `TODO`. Compare all 542 matches with `git grep -n -F`. |
| Wheel verification | Open the 465-member pip 26.1.1 wheel and verify member sizes and SHA-256 hashes against RECORD. Before timing, the verifier must identify a deliberately damaged member. The Python program calls PyPA installer. |
| Road routing | Read the New York DIMACS graph with 264,346 nodes and 733,846 directed arcs. Check the four shortest-path distances against an independent reverse-graph search. A separate run checks the graph size and measures loading alone. |
| ty conformance report | Read 146 Python files and two captured diagnostic runs. Compare the full 109,258-byte GitHub report with Ruff’s original reporter, and check an unchanged-diagnostics control before timing. |

## Historical results

These samples predate native-only compilation. The catalog and conformance
workloads use typed Python ports. The conformance benchmark processes saved
diagnostics and excludes the time spent running ty. The routing time includes
the graph load. Use the separate load result when assessing the cost of
the search itself.

![Imre, CPython and Rust median times](../results/applications.svg)

Median elapsed milliseconds on one AMD EPYC Milan vCPU with warm filesystem caches. The runner rotates execution order, includes process startup and checks the full output after each run. [Samples, build hashes and host activity](../results/applications.json)

| Workload | Imre | Rust | CPython |
| --- | ---: | ---: | ---: |
| uv download catalog | 153.9 | 103.5 | 2,884.0 |
| Source search | 54.5 | 48.1 | 187.5 |
| Wheel verification | 36.9 | 22.6 | 155.2 |
| Road graph load | 61.2 | 60.9 | 531.1 |
| Road routing | 102.7 | 92.6 | 1,926.9 |
| Conformance report | 29.9 | 21.9 | 255.9 |

uv’s original script on CPython took 1,334.3 ms. During the accepted CLI runs, the other 31 vCPUs averaged 0.36–1.84% busy.

In 24 paired rounds, skipping nonmatching split fields and sizing regular-file reads cut Imre’s source search from 165.1 to 54.6 ms. Searching whole files and counting newlines between hits cut Rust from 71.4 to 47.5 ms. In 20 routing rounds, Rust took 127.7 ms with per-node vectors, 103.3 ms with a flat edge table and 84.6 ms with rows of up to four packed edges stored inline. Longer rows and wider values use overflow storage. Imre took 99.1 ms on the same graph. The 95% bootstrap interval for the median paired difference (Imre minus Rust) was 12.8 to 15.9 ms. [Paired samples](../results/application-pairs.json.gz)

In a separate Callgrind run, loading the graph took 464 million instructions in Imre and 460 million in Rust. Including the four routes brought those totals to 812 million and 581 million.

Across 36 paired wheel-verification rounds, sharing the ZIP read buffer cut Imre from 38.1 to 35.7 ms. A separate Linux trace counted 1,402 positional reads before buffering and two after. Enabling SIMD detection for DEFLATE and hashing in 64 KiB chunks cut Rust from 25.0 to 21.8 ms. PyPA installer opens a new `/dev/null` stream for each hashed member and copies the member into it. Adding those file operations to the Rust verifier cost 10.2 ms (95% paired bootstrap interval 9.8–10.3 ms).

The compiler and runtime come from `d76cbc867`. Rust uses release builds. The catalog, router and conformance reporter use ThinLTO and one codegen unit. The Imre router links its runtime with ThinLTO. Imre parses integer fields directly from the input text and stores rows of up to four integer pairs inline.

## Reproduce historical results

From the repository root on Linux, use CPython 3.14.5, clang 18 and an available CPU. The published run used Rust 1.99.0-dev (Ohm). Set `CARGO_BUILD_BUILD_DIR` to a separate shared Ohm build directory.

```sh
python=/path/to/python3.14
dir=$(mktemp -d)
export CARGO_TARGET_DIR="$dir/compiler"
target=$(rustc +ohm --print host-tuple)
lld=$(rustc +ohm --print sysroot)/lib/rustlib/$target/bin/gcc-ld/ld.lld
cargo +ohm -Zohm-defaults=no build --locked --release -p imre-compiler -p imre-runtime
RUSTFLAGS=-Clinker-plugin-lto cargo +ohm -Zohm-defaults=no build --locked --release \
  --target-dir "$dir/bitcode" --target "$target" -p imre-runtime
"$python" benchmarks/applications/build.py --build-dir "$dir/build" --toolchain ohm \
  --imre-prefix "$CARGO_TARGET_DIR/release" --lto-linker "$lld" \
  --lto-runtime "$dir/bitcode/$target/release/libimre_runtime.a"

curl -fL 'https://codeload.github.com/astral-sh/ruff/tar.gz/370f735ce20e5c79777e773249753e006cb2e04e' -o "$dir/ruff.tar.gz"
curl -fL 'https://raw.githubusercontent.com/Sanzo00/Bellman-Ford/c6ef5b7be469e0bea411bf78246474ab7fd997b7/data/USA-road-d.NY.gr' -o "$dir/NY.gr"
wheel=$("$python" -c 'import ensurepip, pathlib; print(next(pathlib.Path(ensurepip.__file__).parent.glob("_bundled/pip-26.1.1-*.whl")))')
"$python" benchmarks/applications/run.py --cpu 13 --build-dir "$dir/build" \
  --ruff-archive "$dir/ruff.tar.gz" --graph "$dir/NY.gr" --wheel "$wheel" --output "$dir/results.json"
uv run --script benchmarks/render_runtime_suite.py "$dir/results.json" --output-dir "$dir/charts"
```
