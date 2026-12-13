# Upstream Python programs

These benchmarks test Imre on unchanged tools from open-source projects. The
[workload catalog](workloads.toml) and [compilation survey](survey.toml) pin
each script by Git commit and SHA-256. Selection favored useful, standalone
programs with standard library imports. The counts measure progress on this
collection and say little about Python projects in general.

## Run on Linux

```sh
cargo build --workspace --release --locked
python3.14 benchmarks/oss/run.py --output benchmarks/local/oss.json
python3.14 benchmarks/oss/run.py --offline --survey-only --output benchmarks/local/checks.json
python3.14 benchmarks/oss/run.py --latency-only --output benchmarks/local/latency.json
python3.14 benchmarks/oss/run.py --workload sra-tools --output benchmarks/local/sra.json
python3.14 benchmarks/oss/run.py --workload graphaligner --output benchmarks/local/graph.json
python3.14 benchmarks/oss/run.py --workload odgi --output benchmarks/local/odgi.json
python3.14 benchmarks/oss/run.py --workload verkko --output benchmarks/local/verkko.json
```

Use a new output path each time. The first full run needs curl and GitHub access
(about 130 MiB). The runner caches and verifies the downloads, including both
GPU source archives, in `benchmarks/local/oss`. Use `--cache DIR` to share
the files between revisions. A changed checksum stops the run, even offline.
Review sources and build rules before updating any pin or expected result.
Only the workload catalog is executed. Each script runs in a temporary
directory and receives a minimal environment. This is **not a sandbox**.

[CI](../../.github/workflows/ci.yml) publishes a job summary and the
`upstream-python` artifact. Incorrect outputs, compiler crashes,
unlocated rejections and failed builds of supported programs fail the job.
Timing is advisory. To reproduce an individual result, use the recorded
revision and toolchain, and check the input pins and CPU.

## Programs we run

| Program | Input and expected output |
|---|---|
| llama.cpp OpenCL embedding | 297 kernels in CMake order, including Adreno. Compare each generated header with an independent C++ raw string encoding. OpenCL is optional. |
| HarfBuzz shader embedding | 16 inputs in Meson order. Compare the headers and copies with those committed upstream. |
| BEDTools genome coverage test | The upstream generator writes a million SAM records to a file. |
| ESPnet transcript cleanup | Prepare a proxy for TED-LIUM from 2,542 public TED transcripts. Split suffixes and sentence boundaries into 265,628 lines without timing metadata. |
| vg FASTQ generation | Extract the 20,000 sequence lines from vg's simulated FASTQ fixture and format them with names and quality scores. |
| systemd ACPI registry update | Process the two vendor CSV files from the systemd tree. |
| NCBI SRA Tools quality counter | Read 10,126 alignments from vg's SAM fixture. Repeat the body 32 times with a single header for a second measurement. |
| Binaryen name stripper | Process the 18,543-line WebAssembly text fixture for the MVP instruction optimizer, including its CHECK comments. |
| LLVM symbol exporter | Format the 79 symbols in `lto.exports` for Linux, macOS and Windows. Run one process per format and verify all three files. |
| CMake Qt Help generator | Rewrite `CMake.qhp` in place. The input is a proxy for the generated Qt Help project, with 893 keyword entries from CMake's command and variable manuals. Restore it before each run and verify the complete rewritten file. |
| Kaldi vocabulary filter | Build a vocabulary from the first 128 TED talks. Replace unknown words from the following 512 talks with `<UNK>`. |
| Kaldi score formatter | Classify 262,144 generated decimal scores by utterance name. |
| GLib data embedding | For `glib-gconstructor`, follow the [Meson rule](https://github.com/GNOME/glib/blob/e33be08bda99f453e497064e9e021d6306bbeb7d/gio/meson.build#L1002) for `gconstructor.h` (4,836 bytes). A separate stress test, `glib-gunibreak`, embeds GLib's `gunibreak.h` (1,682,280 bytes). The `glib-data` job embeds 2,048 copies of the script plus valid and malformed UTF-8. |
| CPython MD5 table | Hash the 1,812,777-byte pip wheel distributed with CPython as a proxy for a Windows installer artifact. Check the filename, digest, size and column spacing. |
| simdutf Base64 tables | Generate the six 16-entry NEON lookup tables for regular, URL and hybrid decoding. The script takes no input. |
| systemd gperf generator | For `systemd-arphrd`, run the [ARPHRD build step](https://github.com/systemd/systemd/blob/781d9d0789379d1ea1f2ecefb804d41e9c8b6c38/src/basic/meson.build#L126). Extract 68 hardware type names from Linux's pinned `if_arp.h` in Clang's macro order. The `systemd-gperf` job converts 1,000 generated names using two include arguments. |
| GraphAligner graph renumbering | Verify the renumbered segments and links and the separate name map on four graph inputs. |
| ODGI adjacency list conversion | Extract each graph's directed links and verify the sorted graph on stdout. |
| V8 inline assembly | Convert LLVM's pinned x86-64 assembler test to C++. |
| LLDB language enum | Read LLVM's pinned DWARF definitions and generate a header in a new directory. |
| OpenMP microtasks | Generate switch cases for zero through 16 arguments. |
| ESPnet manifest splitting | Balance 25,000 generated utterances with tied fractional durations across four files. Verify every partition, including Unicode paths. |
| Verkko read selection | Filter generated graph alignments by selection, gap membership, cut nodes and mapping quality. Check two sizes and path distributions. |
| MicroPython firmware embedding | Escape the generator's own source as a C string. |

The Kaldi inputs are proxies. The filter's Wall Street Journal recipe uses a
licensed corpus. Here 44,430 of 1,174,282 held-out TED tokens are absent from
the vocabulary. The Broadcast News recipe computes scores during training.
We generate scores of both signs with one music utterance per three speech
utterances.

Both CPython and Imre must exit successfully with empty stderr and reproduce
every expected digest, including stdout, even in warmup. The non-GPU digests
come from CPython 3.14.5. Data preparation and hashing are outside the timer.
The compiler checks each unchanged script and produces a standalone native
executable at O3. Only the CLI edit measurement below changes a temporary copy.

## Reading the timings

Each job uses one warmup and six samples per implementation on a pinned
CPU. The order alternates. Wall time includes process startup, file
I/O and shutdown. The GPU jobs launch a **fresh process for each header**
in sequence. A parallel or incremental build can save much less elapsed time.
The LLVM job exercises all three formats in sequence. A typical LLVM build
uses only its target platform's format. The table covers these steps alone.
It does not measure a full project build.

Speedup divides CPython's median by Imre's. Payback estimates how many
identical jobs save enough time to cover one uncached compilation. A dash
means the median showed no saving. Each script is compiled once for all input variants.
Compare sizes before attributing a startup win
to faster processing. The JSON includes raw times, output hashes, toolchain
and harness hashes, and both diagnostic results per survey entry.

Use `--workload glib-data` to run all three GLib inputs and
`--workload systemd-gperf` for both gperf inputs. Use `glib-gconstructor`
to estimate savings in a normal build and `glib-gunibreak` to measure
per-character formatting at scale. Meson does not embed the larger header.

### Native CLI latency

Full runs also measure Binaryen, CMake, systemd and the original Verkko job through the native CLI.
Use `--latency-only` to select just these four jobs, or `--workload cmake`
to run one. Use Imre's bundled toolchain or a Linux installation with
`/usr/bin/clang-18` that supports Imre's build cache. The optional
`--clang` override disables executable caching, so it skips CLI latency.

Each sample uses temporary cache directories and four timed steps.

1. **Empty cache build** measures `imre build`, including publication to the
   cache. Run the resulting executable outside the timer and verify its outputs.
2. **Empty cache run** measures `imre run` with a separate empty cache.
   This includes compilation, linking, cache publication and execution.
3. **Cached run** measures `imre run` on the unchanged source using the
   cache from step 1, including validation, execution and shutdown.
4. **Edit + run** appends one print statement to the temporary source at the
   same path. Time the next `imre run`, including the rebuild. Require the
   extra line on stdout and the same file outputs, then restore the source.

Unexpected cache events or incorrect output fail the run. The filesystem
cache is left warm. The table reports wall medians and the JSON records the
samples under `latency_ns` and the standalone binary size in `executable_bytes`.
Compare the cached run with CPython to see if
launching through Imre saves time. The standalone payback calculation uses
the separate `--no-cache` build and direct executable timings.

### Genome graphs and alignments

ODGI's [LPA fixture](https://github.com/pangenome/odgi/blob/fb43f0817d8f3b81ce854f111d6daed8c4c8cbf4/test/LPA.gfa)
has 3,751 nodes and 5,195 links. The `-64x` jobs keep the topology of 64
disjoint copies, with 240,064 unique nodes and 332,480 links. For GraphAligner
we prefix segment names and update the link endpoints. We omit the header
and paths, which the script ignores. For ODGI we offset the integer node
IDs per copy. The adjacency format omits sequences and link orientations.

Milestone 10 adds two larger graphs. GraphAligner reads the complete
decompressed upstream GFA. ODGI reads every pair of link endpoints in source
order. Neither input is replicated or renumbered during preparation.

| Input | Segments | Links | Key distribution |
|---|---:|---:|---|
| [MineGraph Poales chloroplast subgraph](https://github.com/hubner-lab/MineGraph/tree/b8c9ebfd7511d968d8f2ce763a39a83f2242d473/data) | 95,866 | 125,142 | Sparse IDs, interleaved segments and links, 21 paths |
| [PHI human MHC](https://github.com/at-cg/PHI/blob/910f42890ff79837d6a89a504cb04fd4b553b0b8/test/MHC_4.gfa.gz) | 111,805 | 151,740 | Consecutive IDs, five walks |

Verkko uses synthetic GAF records. The original job has 40,000 reads, two
nodes per walk and one cut node. `verkko-walks` has 120,000 reads and
overlapping walks of 4 to 20 nodes from a pool of 4,096 with 133 cut nodes.
The reference expects GAF records with oriented nodes, no spaces in the
paths, and mapping quality in 0–255. Both inputs exercise the quality threshold and exclude reads used to patch gaps.
The expected outputs contain 16,622 and 45,781 alignments respectively.

The runner compiles three Rust references with `rustc -O`.
[GraphAligner](graphaligner.rs) emits the map in first-seen order.
[ODGI](odgi.rs) sorts and deduplicates flat arrays of 64-bit node IDs and
edges. [Verkko](verkko.rs) removes excluded reads from the eligible set and
streams the alignments, stopping at the first cut node in each candidate
path. Each reference must pass the same output checks as Python.
Every six samples cover all six execution orders. Throughput divides input
size in decimal MB by median wall seconds. For Verkko the size includes
all four input files. Compare rates within a job,
since the small GraphAligner input includes 13 large path records. Lower
Imre / Rust time is better. The report flags speedups below 3× CPython
on the larger graphs, both Verkko jobs, ESPnet transcript cleanup, vg, the larger
SRA job, `glib-gunibreak` and both Kaldi jobs.
It also flags either Verkko job or any larger ODGI job taking over 1.5× the Rust runtime.

## Compilation survey

Thirty scripts from 23 projects failed both ordinary and
`--reachable-only` checks on [Milestone 7](https://github.com/astral-experiments/imre/commit/1e014278fe56bce90f466d64e71263f2ef18d895).
The survey retains the original group and source pin of every script.
CI shows the **current** first diagnostic and location or a pass in each
mode. The survey itself only checks compilation. To promote an entry,
set its `workload` name in `survey.toml` and add the corresponding job
in `workloads.toml` with reviewed inputs and output checks. The runner
reuses the original source pin for the timed job.

The catalog runs 34 jobs from 24 distinct scripts. Seventeen of those
scripts come from the survey, including CPython's installer checksum tool.
The other seven are outside the survey.
