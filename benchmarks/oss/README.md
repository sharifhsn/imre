# Upstream Python programs

These benchmarks test unchanged tools from open-source projects. We pin
each script by Git commit and SHA-256 and track four separate measures.

| Collection | What counts as a pass |
|---|---|
| [Independent sample](sample.toml) | Imre accepts the script in the indicated check mode. |
| [Previously blocked scripts](survey.toml) | Imre accepts a script that failed both modes in Milestone 7. |
| [Milestone 17 challenge](challenge.toml) | Imre accepts a script that failed both modes in Milestone 16. We count output verification separately. |
| [Workload catalog](workloads.toml) | Both the standalone executable and CPython reproduce the expected outputs. Imported modules are counted separately. |

## Run on Linux

```sh
cargo build --workspace --release --locked
python3.14 benchmarks/oss/run.py --output benchmarks/local/oss.json
python3.14 benchmarks/oss/run.py --offline --survey-only --output benchmarks/local/checks.json
python3.14 benchmarks/oss/run.py --latency-only --output benchmarks/local/latency.json
python3.14 benchmarks/oss/run.py --workload sra-tools --output benchmarks/local/sra.json
python3.14 benchmarks/oss/run.py --workload scipy-boost --output benchmarks/local/scipy.json
python3.14 benchmarks/oss/run.py --workload graphaligner --output benchmarks/local/graph.json
python3.14 benchmarks/oss/run.py --workload vcflib-bed --output benchmarks/local/vcflib.json
python3.14 benchmarks/oss/run.py --workload odgi --output benchmarks/local/odgi.json
python3.14 benchmarks/oss/run.py --workload verkko --output benchmarks/local/verkko.json
python3.14 benchmarks/oss/run.py --workload verkko-coverage --output benchmarks/local/coverage.json
```

The ESP-IDF job requires GNU `as` and `objdump`. Use a new output path each time.
The first full run needs curl and access to GitHub and Maven Central
(about 125 MiB transferred and 161 MiB cached). The runner verifies the
downloads, including both GPU source archives, in `benchmarks/local/oss`.
Use `--cache DIR` to share the files between revisions. A changed checksum
stops the run, even offline.
If Maven Central still returns an HTTP error after retries, the runner
requests the same JAR from Google's Maven Central mirror. Both sources must
match the SHA-256 pin. Offline runs never contact either service.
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
| uv and Ruff release checksums | Run the [uv](https://github.com/astral-sh/uv/blob/0c1b869685cb586f0eca1fcaeb91721732fe9c4f/.github/workflows/release.yml#L198) and [Ruff](https://github.com/astral-sh/ruff/blob/d2d83ab1b059d55a9e2a9255ed14d1ef5ac19b55/.github/workflows/release.yml#L229) release steps against 18 and 17 executable archive sidecars. Require the published manifests byte for byte. |
| uv trampoline versions | Run the [version check](https://github.com/astral-sh/uv/blob/0c1b869685cb586f0eca1fcaeb91721732fe9c4f/.github/workflows/test-windows-trampolines.yml#L37) on both workspaces’ lockfiles. Both pin `windows` 0.61.3. Substituting the trampoline lockfile from uv 0.6.0 (0.59.0) must report the mismatch on stderr and exit 1. |
| uv lockfile changes | Run the [fork PR check](https://github.com/astral-sh/uv/blob/0c1b869685cb586f0eca1fcaeb91721732fe9c4f/.github/workflows/ci.yml#L170) on a local Git history of three upstream `Cargo.lock` snapshots. Accept [#23527](https://github.com/astral-sh/uv/pull/23527), which reuses `indexmap`, and an empty diff. Reject the `reflink-copy` upgrade in [#23754](https://github.com/astral-sh/uv/pull/23754) with the package diagnostic on stdout and exit 1. |
| BEDTools genome coverage test | The upstream generator writes a million SAM records to a file. |
| Weblate translation hashes | Compute signed translation IDs with the unchanged [Weblate hash module](https://github.com/WeblateOrg/weblate/blob/4e13717397dfb3ce3de0e4b2d2591e2cf2da9224/weblate/utils/hash.py) and its native dependency, [siphashc 2.9.1](https://github.com/WeblateOrg/siphashc/tree/059f5cedf3d6c7d9376c969fac7e2fa66a8e4f63). See [inputs and timing](#weblate-and-siphashc). |
| [libvirt translation checker](https://github.com/libvirt/libvirt/blob/1ee0aa4abda91f1d0f28be72c6a005552ffb031a/scripts/check-pot.py) | Check libvirt's release template. Verify the exact diagnostics for three broken format placeholders and the handling of a truncated message. |
| SciPy special functions | Run [`convert.py`](https://github.com/scipy/scipy/blob/7eb5bd728c158c40aaec4dbece59ba65fc7545d2/scipy/special/utils/convert.py) on two pairs of [Boost.Math 1.65.1 tables](https://github.com/boostorg/math/tree/5d12dab37383cf1e52539bb1d15180d462a681f5/test). Verify all 1,570 Bessel and incomplete beta rows in `scipy-boost` and all 6,200 noncentral beta and chi-squared rows in `scipy-boost-6200`. The [Rust reference](scipy-boost.rs) processes one table per file and preserves the original decimal spellings. An incorrect second row count must leave the first file intact, produce no second file and report the mismatch. |
| vcflib VCF to BED | Run [`vcf2bed.py`](https://github.com/vcflib/vcflib/blob/b6f022c3980b754bb901d1a70766dd3d6e3cf990/scripts/vcf2bed.py) unchanged on two upstream samples. Verify all 21,058 BED records for scaffold612 and all 6,109 for the chromosome 22 sample. |
| UCSC Virtual Geneticist | Run [`vgVariantToBed.py`](https://github.com/ucscGenomeBrowser/kent/blob/2b109d3fbe51afb2c24790f77e2e21986d360151/src/hg/makeDb/scripts/vgVariant/vgVariantToBed.py) on 8,192 synthetic variants. Check the escaped HTML in every BED row. A malformed variant must report its line number and preserve the preceding rows. |
| ESPnet transcript cleanup | Prepare a proxy for TED-LIUM from 2,542 public TED transcripts. Split suffixes and sentence boundaries into 265,628 lines without timing metadata. |
| vg FASTQ generation | Extract the 20,000 sequence lines from vg's simulated FASTQ fixture and format them with names and quality scores. |
| systemd ACPI registry update | Process the two vendor CSV files from the systemd tree. |
| NCBI SRA Tools quality counter | Read 10,126 alignments from vg's SAM fixture. Repeat the body 32 times with a single header for a second measurement. |
| Binaryen name stripper | Process the 18,543-line WebAssembly text fixture for the MVP instruction optimizer, including its CHECK comments. |
| Bazel SHA-256 wrapper | Hash the same pip wheel as the CPython installer job, using 65,536-byte reads. Check the digest file. |
| Bazel Log4j cache merger (imported module) | A [local driver](bazel-log4j-merge.py) uses Bazel’s reader and writer to merge 249 plugins from the Log4j Core and JSON Template Layout 2.24.3 JARs from Maven Central. Verify the entire 24,557-byte cache. The independent sample checks Bazel’s CLI separately. |
| Blender tab formatter | Read 2,048 generated functions with indentation, internal tabs and Unicode comments from stdin. |
| ESP-IDF library placement | Assemble an ELF object with three required symbols and 4,096 helpers. Run GNU objdump to check their sections. The object is never executed. |
| Godot CI log | Scan a generated build log for leaks. Check the warning for two suppressed reports. |
| Godot copyright, file and header formatters | Restore two files per script before each run. Check rewritten copyright comments, BOMs, line endings and pragma guards byte for byte. |
| gRPC reference leak detector | Read 8,192 simulated reference lifetimes on stdin. Each has a reallocation and all but three are released. |
| Meson file cleanup | Walk a temporary build tree. Require all 16 object files to disappear and all 16 source files to remain unchanged. Restore the inputs for each run. |
| Meson version tag | Run `printf` with a fixed version string, extract the tag and substitute it in a header. |
| Meson configuration converter | Read a generated configuration with all 331 function names from the script, two header checks, two size checks and one unknown token. |
| lwIP SARIF checker (U-Boot) | Scan two runs with 8,192 warnings. Check driver and extension metadata, both forms of rule index, a missing index and a diagnostic for an invalid index. |
| Zephyr errno validation | Compare two generated headers with the host's errno definitions in opposite orders. |
| Redis format macros | Generate the C preprocessor helpers for up to 160 arguments and check stdout. |
| Apache Arrow Parquet table generator | Generate eight gearhash tables of 256 values each. Verify the 44,656-byte header against the [file committed alongside the script](https://github.com/apache/arrow/blob/d74964a344af7891ae101f756633555f161d4b42/cpp/src/parquet/chunker_internal_generated.h). |
| LLVM symbol exporter | Format the 79 symbols in `lto.exports` for Linux, macOS and Windows. Run one process per format and verify all three files. |
| CMake Qt Help generator | Rewrite `CMake.qhp` in place. The input is a proxy for the generated Qt Help project, with 893 keyword entries from CMake's command and variable manuals. Restore it before each run and verify the complete rewritten file. |
| Kaldi vocabulary filter | Build a vocabulary from the first 128 TED talks. Replace unknown words from the following 512 talks with `<UNK>`. |
| Kaldi score formatter | Classify 262,144 generated decimal scores by utterance name. |
| GLib data embedding | For `glib-gconstructor`, follow the [Meson rule](https://github.com/GNOME/glib/blob/e33be08bda99f453e497064e9e021d6306bbeb7d/gio/meson.build#L1002) for `gconstructor.h` (4,836 bytes). A separate stress test, `glib-gunibreak`, embeds GLib's `gunibreak.h` (1,682,280 bytes). The `glib-data` job embeds 2,048 copies of the script plus valid and malformed UTF-8. |
| CPython MD5 table | Hash the 1,812,777-byte pip wheel distributed with CPython as a proxy for a Windows installer artifact. Check the filename, digest, size and column spacing. |
| simdutf Base64 tables | Generate the six 16-entry NEON lookup tables for regular, URL and hybrid decoding. The script takes no input. |
| systemd gperf generator | For `systemd-arphrd`, run the [ARPHRD build step](https://github.com/systemd/systemd/blob/781d9d0789379d1ea1f2ecefb804d41e9c8b6c38/src/basic/meson.build#L126). Extract 68 hardware type names from Linux's pinned `if_arp.h` in Clang's macro order. The `systemd-gperf` job converts 1,000 generated names using two include arguments. |
| systemd DNS lookup | Extract all 90 type names from systemd's enum and check the complete table passed to gperf. |
| Wireshark PostScript | Generate `ps.c` from Wireshark's `print.ps` and check every byte of the C source. |
| GraphAligner graph renumbering | Verify the renumbered segments and links and the separate name map on four graph inputs. |
| ODGI adjacency list conversion | Extract each graph's directed links and verify the sorted graph on stdout. |
| Keon Fenwick tree (imported module) | A [local driver](keon-crossings.py) counts edge crossings between two layers ordered by node ID. It uses the same directed links as ODGI on Poales and MHC. Expected counts are 10,672,446 and 25,870 respectively. |
| Merging tables | Run a standalone union-find exercise on PHI's MHC graph. Use each segment's sequence length as its initial table size and each link, in source order, as a merge. Verify the entire series of 151,740 running maxima. The final component contains 5,180,039 bases. |
| Substring equality | Run a standalone hashing exercise on the first 250,000 bases of PHI's CHM13 MHC walk. Generate 198,744 comparisons of 16, 32 or 64 bases between successive occurrences of an eight-base sequence. Direct byte comparisons verify every answer, including 2,853 matches. |
| V8 inline assembly | Convert LLVM's pinned x86-64 assembler test to C++. |
| LLDB language enum | Read LLVM's pinned DWARF definitions and generate a header in a new directory. |
| OpenMP microtasks | Generate switch cases for zero through 16 arguments. |
| ESPnet manifest splitting | Balance 25,000 generated utterances with tied fractional durations across four files. Verify every partition, including Unicode paths. |
| Verkko read selection | Filter generated graph alignments by selection, gap membership, cut nodes and mapping quality. Check two sizes and path distributions. |
| Verkko node coverage | Sum coverage for each graph segment from oriented paths. Check clipped read placements, two partitions of the same chain, and five PHI haplotype walks. |
| MicroPython firmware embedding | Escape the generator's own source as a C string. |

The [Milestone 17 challenge](#milestone-17-challenge) adds further catalog entries.

The Kaldi inputs are proxies. The filter's Wall Street Journal recipe uses a
licensed corpus. Here 44,430 of 1,174,282 held-out TED tokens are absent from
the vocabulary. The Broadcast News recipe computes scores during training.
We generate scores of both signs with one music utterance per three speech
utterances.

Both CPython and Imre must return the expected exit status and stderr and reproduce
every expected digest, including stdout, even in warmup. Most digests come
from CPython 3.14.5. Data preparation and output
hashing are outside the timer.
The compiler checks each unchanged script and produces a standalone native
executable at O3. Only the CLI edit measurement below changes a temporary copy.

For entries with a `driver`, the runner copies that file next to the pinned
upstream module. It compiles the driver with the default build and runs CPython
with `-Es` so the driver can import its sibling. Timings include the driver.
The JSON records both file hashes. These jobs do not count toward standalone
script coverage.

### Weblate and siphashc

```sh
python benchmarks/oss/run.py --workload weblate-hash --samples 12 --output hashes.json
```

The driver makes the [two calls used on a Weblate translation unit](https://github.com/WeblateOrg/weblate/blob/4e13717397dfb3ce3de0e4b2d2591e2cf2da9224/weblate/trans/models/unit.py#L3750-L3757), importing `calculate_hash` from the
original module in isolation. A Weblate server and database aren't needed.
The runner builds the C wrapper for each Python runtime and links the same
optimized SipHash object into CPython's extension, the standalone Imre program,
and a [Rust loop](weblate-hash.rs). Imre uses an external [type stub](siphashc/siphashc.pyi).
You'll need the reference CPython's development headers and `ar`.

| Weblate job | Arguments to `calculate_hash` |
|---|---|
| French targets | Each of the 6,338 translations, including empty ones |
| French targets, fresh | The same translations, decoded and split anew on each pass |
| French content | Each source and its context as two separate arguments |
| French content with context | The 322 French entries whose context is nonempty |
| libvirt message IDs | Each of 11,275 source messages from libvirt’s release template |
| libvirt content | The same messages with an empty context as the second argument |

Preparation excludes the metadata header and obsolete entries and joins
plural forms with [Weblate's separator](https://github.com/WeblateOrg/weblate/blob/4e13717397dfb3ce3de0e4b2d2591e2cf2da9224/weblate/trans/util.py#L124-L138).
Each target or content run must reproduce the full ordered vector of signed IDs. Separate
checks cover the unsigned hashes of the singular message IDs, zero and three
parts, mixed text and bytes, embedded NULs, and invalid key lengths.

Two jobs call `siphashc.siphash` directly and verify the unsigned hashes.
**Fresh bytes** splits the same French targets on a NUL byte each pass
and hashes all 6,338 fields in order, without decoding text. Rust splits
and hashes borrowed byte slices. **Bulk** hashes the entire French PO
file as one bytes argument.

Each program reads its input bytes once. Each catalog sample covers at least
half a million hashes after subtracting the one-pass control.
The bulk job hashes its input 256 times. To estimate time per call, each sample
also runs one pass with the same startup, input, and output. The runner
alternates which process runs first, subtracts the paired times, and divides
by the number of additional calls.

The **fresh Weblate** job starts with the extracted French targets in memory as
UTF-8 bytes. Each pass decodes and splits those bytes, hashes each target
once and stores the IDs. The timing includes Imre creating and releasing
the C string views on each pass and excludes PO parsing and database writes.
Rust validates UTF-8 each time and hashes borrowed slices. Both the warm
and fresh runs must produce the same 6,338 IDs.

The **warm** jobs reuse their inputs. For single-part hashes and bulk bytes,
the subtraction removes any first-pass cost of making a NUL-terminated copy.
For two-part hashes it includes joining the strings and preparing the result
for C on every call.

Throughput counts the prepared input once per pass.
Compile time and payback assume the extension is already installed.
The loop goals are 2× CPython's speed for Weblate IDs and at least CPython’s
throughput for direct extension calls. Rust ratios are reported alongside both.

**Middle half** shows how speedup varied across rounds. Within each
round we subtract each engine's one-pass time and divide CPython's
result by Imre's. We report the 25th–75th percentiles of those ratios.
A range of 1.7–2.2× straddles the 2× goal. A range that crosses 1×
means that each engine was faster in some rounds.

The goal uses the ratio of each engine's median time per hash. Those
medians can come from different rounds, so their ratio can fall outside
the paired range.

If subtraction gives zero or less for either engine, that round can't
give a meaningful ratio. The table then shows how many rounds were usable
for the range. Fewer than two usable rounds leave it unresolved. All rounds
still count toward the medians and the goal.

### Biopython DNA motif scoring

```sh
python benchmarks/oss/run.py --workload biopython-pwm --output motifs.json
```

How much time does Python add when C scores a DNA sequence and Python selects the hits?
The [driver](biopython-pwm.py) calls Biopython’s unchanged
[`_pwm` scorer](https://github.com/biopython/biopython/blob/7a9c76cce8c6a58db791be2b12a135af210cedf2/Bio/motifs/_pwm.c)
with a 12-by-4 matrix of doubles. The scorer writes a float32 score in place for every
12-base window. The **scan** jobs measure that call. The **filter** jobs also build a list
of the zero-based positions with scores ≥ 0. Each job reuses its matrix and score buffer.

| Input from Biopython’s [NC_005816.1 plasmid fixture](https://github.com/biopython/biopython/blob/7a9c76cce8c6a58db791be2b12a135af210cedf2/Tests/GenBank/NC_005816.fna) | Scores per call | Positions selected |
|---|---:|---:|
| 32 bases around the first hit (`[208:240]`) | 21 | 1 |
| Complete 9,609-base sequence | 9,598 | 18 |

We use the same SRF motif, pseudocount and background as Biopython’s
[six-score test](https://github.com/biopython/biopython/blob/7a9c76cce8c6a58db791be2b12a135af210cedf2/Tests/test_motifs.py#L5104-L5122).
The plasmid scan is our workload. A hit means the window met the log-odds threshold
on the forward strand. It makes no claim about binding in this organism.
An independent [scalar calculation](biopython.py) checks the full ordered score bytes
and positions. Untimed cases cover the published scores, mixed and ambiguous bases,
a sequence one base shorter than the motif, and a successful keyword call after
a converter rejects a buffer.

This tests the C scoring module. Biopython’s public Python wrapper requires NumPy.
Our driver uses standard-library arrays and runs CPython with site packages disabled.
Imre and the [Rust loop](biopython-pwm.rs) link the same object. A
[C adapter](pwm/scorer.c) exposes the private scorer to Rust. The CPython build
compiles the same source with CPython’s headers. Rust calls the scorer directly
and reuses a vector for the hits.

The loop table reports ns per scan, including hit selection for **filter**.
It subtracts a matched one-pass control in each round, as for Weblate above.
Our target is at least CPython’s speed in all four jobs. Throughput counts
DNA bases scanned, one byte each. Compile time assumes the extension is already built.

## Reading the timings

Jobs use one warmup and six samples per implementation on a pinned CPU.
Verkko node coverage, Weblate and Biopython use 12 samples. The short uv and Ruff release
checksum jobs use 30 samples. Use `--samples`
to override these defaults. Wall time includes process
startup, file I/O and shutdown. The GPU jobs launch a **fresh process for each header**
in sequence. A parallel or incremental build can save much less elapsed time.
The LLVM job exercises all three formats in sequence. A typical LLVM build
uses only its target platform's format. The table covers these steps alone.
It does not measure a full project build.

The runner waits for process exit and uses a separate alarm for the timeout.
Earlier versions used CPython's timed wait, which could sleep for an extra
millisecond after stderr closed. Rerun both revisions with the same harness
when comparing short jobs or jobs that launch many processes.

Three-engine jobs cycle through `ABC CBA ACB BAC CAB BCA`, where A is
CPython, B is Imre and C is Rust. Warmup uses `BCA`. Every six samples,
each engine follows itself and each of its peers twice, counting transitions
between samples. This keeps any slowdown after a long process from
consistently favoring one engine. Use multiples of six for balanced runs.

Speedup divides CPython's median by Imre's. Payback estimates how many
identical jobs save enough time to cover one uncached compilation. A dash
means the median showed no saving. Each script is compiled once for all input variants.
Compare sizes before attributing a startup win
to faster processing. The JSON includes raw times, output hashes, toolchain
and harness hashes, and both diagnostic results per survey entry.

Use `--workload glib-data` to run all three GLib inputs and
`--workload systemd-gperf` for hardware and error names. Use `glib-gconstructor`
to estimate savings in a normal build and `glib-gunibreak` to measure
per-character formatting at scale. Meson does not embed the larger header.

Use `--workload uv-trampoline` or `--workload uv-lock-changes` for the uv checks.
The second job needs Git. Setup creates a temporary repository with no
remote, hooks or inherited Git configuration. Both changed diffs replay
the fork policy on merged changes. The lockfile after #23754 is identical
to the one immediately before #23527. Each changed diff launches three Git subprocesses
and parses two 740-package lockfiles. The unchanged case launches only
`git diff` and skips TOML parsing. Timings include the subprocesses.
The [Rust reference](uv-locks.rs) uses the same Git commands, parses
complete TOML documents into typed package records and compares hash sets.
Each of the five cases checks stdout, stderr and exit status for all three
implementations. Each job's JSON `input_pins` identifies the revision,
path and SHA-256 of both lockfiles by role. Compare elapsed time in the
“Standalone wall time against Rust” table. For offline runs,
first cache the Rust dependencies with `cargo fetch --locked --manifest-path
benchmarks/oss/Cargo.toml`.

### Release manifests

Use `--workload uv-checksums` or `--workload ruff-checksums`. The runner
fetches `dist-manifest.json` and `sha256.sum` from the pinned
[uv 0.13.15](https://github.com/astral-sh/uv/releases/tag/0.13.15) and
[Ruff 0.17.7](https://github.com/astral-sh/ruff/releases/tag/0.17.7) releases.
It removes executable checksums from each manifest and reconstructs the
individual `.sha256` files from the checksum list. The `sidecars_sha256`
pin hashes GitHub's binary SHA-256 asset digests for those files in sorted
archive-name order. Empty archive markers satisfy Ruff's presence check.
Neither script reads the archives.

Only reconstruction is timed. The [Rust reference](dist-checksums.rs),
CPython and Imre must all reproduce the complete published file. Untimed
cases in the JSON `checks` verify a stale digest, an empty directory and a
malformed final checksum. They also cover uv's warning for an unknown
sidecar and Ruff's distinction between an omitted archive and a missing
sidecar. Failures must leave the original file unchanged. For explicit
`ValueError` exceptions, Imre must reproduce CPython's full traceback.
For a missing file, only the final exception line is compared. Rust must
report the same final diagnostic and exit status.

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

The [vcflib reference](vcflib-bed.rs) uses checked 64-bit coordinates.
On each uncompressed file we target at least 3× CPython’s speed and at
most 2× Rust’s wall time.

Untimed checks compare Imre’s tracebacks and partial output with CPython’s.
A coordinate can exceed the digit limit on input or cross it when vcflib
computes an interval end or UCSC computes a block offset.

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

Verkko read selection uses synthetic GAF records. The original job has 40,000 reads, two
nodes per walk and one cut node. `verkko-walks` has 120,000 reads and
overlapping walks of 4 to 20 nodes from a pool of 4,096 with 133 cut nodes.
The reference expects GAF records with oriented nodes, no spaces in the
paths, and mapping quality in 0–255. Both inputs exercise the quality threshold and exclude reads used to patch gaps.
The expected outputs contain 16,622 and 45,781 alignments respectively.

Verkko [calculates node coverage](https://github.com/marbl/verkko/blob/675c4f742e618aa8cd76aa6a579f9b35ed5104ce/src/Snakefiles/4-processONT.sm#L102-L108)
from trimmed Oxford Nanopore alignments. We run its unchanged script with
generated GAF inputs and verify every row of the coverage table in graph order.

| Job | Graph and alignments |
|---|---|
| `verkko-coverage` | A synthetic chain of 4,096 segments, each 4,096 bases long. The 8,192 overlapping placements span 1–32 segments in either direction. Clipping 512 bases on the left and 1,024 on the right tests fractional coverage. |
| `verkko-coverage-16` and `verkko-coverage-32768` | Visit the same 32,768 single-base nodes once, in 2,048 paths of 16 nodes or a single path. Both outputs are identical. Compare elapsed times to detect repeated scans of long strings. |
| `verkko-coverage-mhc` | Treat each of the PHI graph's five haplotype walks as a full-length alignment. Each spans about five million bases and 71,000 node visits. These paths are much longer than typical read placements. |

For these graphs, the runner compiles seven Rust references with `rustc -O`.
[GraphAligner](graphaligner.rs) emits the map in first-seen order.
[ODGI](odgi.rs) sorts and deduplicates flat arrays of 64-bit node IDs and
edges. The [crossing counter](keon-crossings.rs) mirrors the Python driver
and Keon's `construct()`. Both sort edge pairs, build a Fenwick tree by
adding each destination frequency, then query and remove each edge.
[Merging tables](merging-tables.rs) uses union by rank,
path halving and machine-sized unsigned integers. Like the Python script's
`input()` loop, it flushes each answer before reading the next query. This
I/O can dominate the cost of merging. The startup control uses the first link
between the first two segments.
[Substring equality](substring-equality.rs) computes the same two polynomial
prefix hashes and powers as the upstream script, using 64-bit unsigned
integers. It reads the query file at once and buffers its answers.
[Verkko read selection](verkko.rs) removes excluded reads from the eligible set and
streams the alignments, stopping at the first cut node in each candidate
path. [Node coverage](verkko-coverage.rs) indexes graph segment names and
accumulates coverage in a vector while scanning each path.
Each reference must pass the same output checks as Python.
Every six samples cover all six execution orders. Throughput divides input
size in decimal MB by median wall seconds. Verkko read selection counts
four input files and coverage counts both the graph and the alignments.
Compare rates within a job,
since the small GraphAligner input includes 13 large path records. Lower
Imre / Rust time is better. The report flags speedups below 3× CPython
on the larger graphs, substring equality, Verkko read selection, ESPnet
transcript cleanup, vg, the larger SRA job, `glib-gunibreak` and both
Kaldi jobs. For Verkko coverage the goal is 2× CPython.
It also flags any Verkko or larger ODGI job taking over 1.5× the Rust runtime.

## Independent compilation sample

Milestone 15 froze 100 distinct scripts **before checking any of them with
Imre**. Milestone 16 used the first diagnostics to choose compiler
work. The sample now measures progress on a known set of programs.
Its projects, paths, revisions and checksums are unchanged.

| Revision | Default check | Reachable-only check | Verified in CI |
|---|---:|---:|---:|
| [Milestone 15](https://github.com/astral-experiments/imre/commit/4b90bc882f4a2983e306d8206725b7a589347723) | 3/100 | 3/100 | 1/100 |
| Milestone 16 | 19/100 | 19/100 | 14/100 |
| Milestone 17 | 19/100 | 19/100 | 14/100 |
| Milestone 18 | 23/100 | 23/100 | 20/100 |
| Milestone 20 | 25/100 | 25/100 | 25/100 |
| Empty-list inference (SciPy converter) | 26/100 | 26/100 | 26/100 |

Milestone 18 adds six runtime checks from the frozen sample. The original
projects, revisions, paths and script checksums are unchanged.

| Tool | Inputs and checks |
|---|---|
| Zstd version extractor | Read `lib/zstd.h` pinned at the same revision and print `1.6.0`. |
| Godot .NET formatter | Find the matching nested project, skip a hidden one and generate the props file. A temporary `dotnet` stub prints its environment flag and each argument, including a filename with a space. |
| gRPC banned functions | Walk over 18,000 hard-linked synthetic C++ files and a header containing an allowed use of a logging function. Verify the reported file count. |
| gRPC deprecated headers | Run the system `diff` on headers generated from the script's own template. Check removal of the temporary files and require exit status 1 with a diagnostic for one invalid include among the synthetic sources. |
| Meson file copier | Copy a text file and a subdirectory containing a binary file with a Unicode name. Check both digests in a new output tree. |
| OpenSSL fuzz helper | A temporary stub checks the corpus, crash and seed directories and writes its first argument to a file. Verify the printed command, replacing exactly five instances of the absolute temporary directory prefix before hashing. |

The Godot and OpenSSL checks exercise the wrappers without installing the
.NET SDK or running a fuzzer. Timings include the child processes.

Milestone 20 adds runtime checks for the three scripts that previously passed
compilation alone.

| Tool | Inputs and checks |
|---|---|
| NumPy release notes | Copy synthetic Unicode release notes using the system `cp`. A local Pandoc stub requires the copied file and records its arguments in place of Markdown. Check both output files. |
| SciPy submodule paths | Read a synthetic `.gitmodules` with mixed line endings, spaces and Unicode. Verify all four paths in order after checking and normalizing the temporary directory prefix. |
| U-Boot patman stub | Require empty stdout, the exact installation notice on stderr and exit status 1. The script installs nothing and exercises no patch-management logic. |

An output match establishes behavior only for the inputs exercised.

We chose 20 projects new to the benchmark, covering build
tools, databases, embedded systems, graphics, networking and scientific
computing. Nineteen contributed scripts. The [pins](sample.toml) include
curl, which had no eligible paths.

| Scripts per project | Projects |
|---:|---|
| 6 | Arrow, Bazel, Blender, DuckDB, ESP-IDF, Godot, gRPC, Meson, NumPy, OpenCV, PyTorch, SciPy, U-Boot, Z3, Zephyr |
| 4 | Zstandard |
| 3 | Kubernetes |
| 2 | OpenSSL |
| 1 | Git |

[The selector](select_sample.py) ranks regular `.py` files by the SHA-256 of
their repository-relative path. In sorted project order it takes one eligible
script per project each round, skipping duplicate contents. Scripts must
compile on CPython 3.14.5, fit in 64 KiB, and have a main guard or a shebang
with a top-level loop or call. Every explicit import must be absolute with a
top-level name in `sys.stdlib_module_names`. The selector skips common test,
example and vendor paths. It uses Git objects directly, without executing
the scripts or consulting Imre.

This samples small tools in the chosen projects. The import filter misses
dynamic imports, external commands and required data. A file can be a
wrapper or a stub. The pass rate cannot estimate coverage of all Python
programs or of individual stdlib APIs.

CI downloads just the 100 pinned files (764,278 bytes total) for this
sample and runs `imre check` with and without `--reachable-only`. If a
script passes strict checking, CI also requires it to pass reachable checking.
The `sample` array records the first diagnostic in each mode. A
`stdlib/` prefix identifies a location in Imre's embedded modules. Fixing
a first error may uncover further blockers. Add new passes in both modes to
`accepted` in the manifest to catch regressions. When adding a reviewed
script to the workload catalog, move it from `accepted` to `workloads`
and assign the corresponding job name. To replay the selection
itself, supply Git repositories containing the pinned commits under
`DIR/OWNER/REPO` and run the following on Linux.

```sh
python3.14 benchmarks/oss/select_sample.py DIR
```

### Fork blocker report

Run the fork's native checker on the same isolated, checksum-verified inputs.
The command records both survey verdicts and the JSON from
`imre check --all-blockers --blockers-json -` for every script. It never runs
the downloaded programs. Add `--offline` to require a populated cache.

```sh
python3 benchmarks/oss/blockers.py target/debug/imre > blockers.json
```

Use `default` for the ordinary first error. The blocker list is sorted by
source location. Count entries with `cascade: true` separately because they
may result from an earlier edit to the in-memory copy. A scan with
`complete: false` stopped early. Even a finished scan can hide diagnostics
when removing a whole statement or definition.

## Previously blocked scripts

Thirty scripts from 23 projects failed both ordinary and
`--reachable-only` checks on [Milestone 7](https://github.com/astral-experiments/imre/commit/1e014278fe56bce90f466d64e71263f2ef18d895).
The survey retains the original group and source pin of every script.
CI shows the **current** first diagnostic and location or a pass in each
mode. The survey itself only checks compilation. To promote an entry,
set its `workload` name in `survey.toml` and add the corresponding job
in `workloads.toml` with reviewed inputs and output checks. The runner
reuses the original source pin for the timed job.

Both modes accept 21/30 survey scripts. The catalog runs 125 timed jobs
covering 90 standalone scripts and three modules imported by local drivers.
Of the standalone scripts, 21 come from the survey, 26 from the independent
sample, 27 from the challenge and 16 appear only in the catalog.

## Milestone 17 challenge

We picked [32 more tools](challenge.toml) from 18 projects because a small
source edit let each run on the [Milestone 16 compiler](https://github.com/astral-experiments/imre/commit/1390c0e2eff76403d2361499b4a814ccb4552238).
All 32 originals failed both checks. This deliberate selection measures
progress on common blockers. It does not estimate general Python coverage.
The pins do not overlap the earlier collections.

The target was 16 unchanged scripts passing both checks and matching CPython
in CI. Milestone 17 verifies 27/32. The challenge pins list the purpose of
each script. The JSON report records the first error in each mode for the
remaining scripts. A `workload` name requires acceptance in both modes and
links the script to its timing and output checks.

| Workloads | What we check |
|---|---|
| Blender build options, DuckDB HTML, libadwaita palette, Zephyr error and signal tables | Use CMake, HTML, SCSS and headers from the same upstream commits as the scripts. Check the complete generated files or stdout. |
| Wireshark ignore filter | Filter 4,098 paths with the project's pinned configuration. |
| Galaxy FASTA filtering, FASTA length and FASTQ conversion, UCSC BED12 conversion | Process 8,192 generated records per tool. Include empty sequence lines, a malformed tabular row and multiple BED blocks. |
| PyTorch CI refs, header wrapping and GPU embedding, DuckDB artifact merging | Check append behavior, untouched and rewritten files, sorted binary inputs, Unicode names and overlapping output paths. |
| Blender C assets and comment conversion, Autocycler navigation, NumPy documentation | Check binary contents, rewritten text and editor output. |
| FreeType, Tesseract, LLVM | Generate trigonometric, activation and control-flow tables or code. |
| Clang, ESP-IDF, GCC, gRPC, libvirt | Summarize a scan log, check symbols, compare parameter and tracer documentation, fix includes and merge service sections. |

The ESP-IDF, GCC parameter and gRPC include jobs must exit with status 1.
ESP-IDF must identify both forbidden helpers on stderr. gRPC must rewrite
the include despite its failure status. All other challenge jobs require empty stderr. Two upstream regex literals trigger a CPython syntax warning
which the runner suppresses for those scripts. DuckDB and both Zephyr
generators include an absolute path in the output. We verify the temporary
directory prefix occurs exactly once and replace it with `./` before hashing.
No source edits are used. Most inputs are synthetic and each job exercises
specific paths through its tool.

Five tools still fail compilation. The first blockers are gRPC's custom
`defaultdict` factory, a possible empty match in libvirt's export generator,
an untyped LLDB lambda, an integer passed to a float parameter in Zephyr's
thermistor tool and the UART generator's `w+b` mode.

## Milestone 18 throughput on larger inputs

Four Milestone 17 tools also have Rust references. Use `--workload` followed
by a script name to run all its input sizes. The `-64x` jobs repeat the
original input 64 times. All implementations read the same bytes and must
produce identical outputs, including on the minimum-input startup controls.

| Script | Large input | Rust reference |
|---|---|---|
| `galaxy-fastq` | 524,288 four-base reads and 64 malformed rows. The separate `-150bp` job uses 262,144 distinct read names, 150-base reads and one malformed row. | Select the requested columns as borrowed fields. Skip incomplete rows. |
| `galaxy-length` | 524,288 multiline FASTA records. | Count sequence characters and write the first word of each title with its length. |
| `ucsc-bed12` | 524,288 one- and two-block records. | Parse coordinates as signed 64-bit integers and compute relative block starts. |
| `duckdb-html` | 4,553,984 bytes of repeated template data. | Read the binary input, append a NUL, then stream a header using a table of decimal spellings for all 256 bytes. |

The sequence and BED data are synthetic. The Rust programs use buffered
output and target the input domains and options exercised here. The two
large FASTQ jobs each target at least 2× CPython's speed and at most
1.5× Rust's wall time. All large jobs should beat CPython. Timing goals
are advisory on shared CI runners.

The report separates uncached Imre and `rustc -O` build times from execution.
Minimum-input latency includes startup, basic I/O and shutdown. It uses an
empty input except for FASTA, where a title is required. The JSON stores this
control under `startup` on each original job. Controls do not count toward
catalog totals. Throughput divides input size by the full median wall time
without subtracting startup. The warmup uses a [small Linux launcher](../catalog_process_usage.c)
built with `cc` to measure peak resident memory via `wait4`. Timed runs
launch the program directly.

## Milestone 19 header generators

Run `--workload duckdb-html` or `--workload pytorch-hsa` to reproduce
these checks. Each generator writes an entire C++ header. CI verifies
stdout and the complete header on every invocation.

- For `duckdb-html-64x`, the goals are at most 2× the streaming Rust
  median wall time and 40 MiB peak RSS. An additional control runs the
  same Rust formatter with `--buffered`. It assembles the header in a
  preallocated vector and writes it to disk in one call. The JSON records
  this control as `rust_buffered`.
- For `pytorch-hsa-64x`, we repeat the bytes of each of four synthetic
  GPU code objects 64 times. PyTorch formats 2,099,328 bytes as hexadecimal
  literals in an 11,154,038-byte header. We measure time and peak RSS
  against CPython. This job needs no GPU.

The CI summary and JSON (`goals_met`) report whether the large DuckDB
and both large FASTQ jobs met their targets on that run. A performance
miss is advisory. An output mismatch fails the run.

DuckDB finishes formatting before it opens the destination file. Imre
keeps that order. The local `lines` list is used only for appends and
the final join, so Imre can write each decimal row directly into the
joined string. It reads contiguous bytearray slices while formatting
each row and reuses the finished string for the enclosing template
when it has a single owner. An alias that reads individual list items
keeps the ordinary native list.

## Unannotated constructors

The two standalone programs come from the same
[algorithms repository](https://github.com/roctubre/data-structures-algorithms/tree/396bde5da4c26dff6a044db94f6f7483ba47d3f6/data_structures).
Both keep their upstream source and filenames. Their constructors illustrate
two common ways a field acquires a type. The union-find caller supplies
a list of row counts. The substring solver builds integer lists in its
initializer, then fills them in a loop.

| Program and input | CPython (ms) | Imre (ms) | Rust (ms) |
| --- | ---: | ---: | ---: |
| Table merges, 151,740 MHC links | 279.81 | 87.66 | 52.57 |
| Substring equality, 198,744 CHM13 queries | 365.46 | 49.12 | 11.88 |
| Imported Keon tree, Poales crossings | 405.18 | 44.25 | 9.52 |
| Imported Keon tree, MHC crossings | 270.44 | 32.71 | 7.36 |
| Imported Bazel merger, two Log4j JARs | 29.70 | 2.54 | — |

These are median process wall times from six runs per implementation on
one AMD EPYC core with CPython 3.14.5. The
[CI run](https://github.com/astral-experiments/imre/actions/runs/49326656557)
records input and output hashes, individual samples, and compilation cost
in its `upstream-python` artifact. Timings include startup and I/O.
Compilation took 225 ms for table merges and 250 ms for substring equality.
On these inputs, the runtime savings repay compilation after two executions
for table merges and one for substring equality.

The Bazel Log4j result measures a short-lived build tool invocation. It gives
little information about sustained plugin-processing throughput. The
standalone Log4j CLI still fails compilation. These workloads leave the
Milestone 20 independent sample score unchanged.

## Milestone 20 JSON tools

Both scripts now compile unchanged. They read data pinned to the same upstream revision as the script.
Use `--workload bazel-lock` or `--workload esp-rom` to replay them.

- **Bazel** merges its 700,054-byte checked-in `MODULE.bazel.lock` into
  a simulated fresh resolution. The fresh lock has one fewer registry
  entry, stale extension facts and no version map. The merge must keep
  the changed registry, replace the facts and insert the empty version
  map. A minimum-input control checks missing and null overrides, Unicode
  keys and nested values. The `-32x` stress job repeats each of the five
  extensions' facts 32 times under distinct IDs. Both inputs total
  20,323,086 bytes. We check the complete output, including indentation,
  key order and trailing newline.
- **ESP-IDF** generates GDB commands for all 11 targets in `roms.json`
  and a warning for an unknown target. We use a Unicode directory name
  for the symbol files and verify all 12 invocations' combined stdout.
  Neither GDB nor firmware is needed.

The [Bazel reference](bazel-lock.rs) parses both documents with
`serde_json` insertion order enabled, moves the selected fields and
pretty-prints to a buffered file. Its Rust build time includes dependencies
built from the [locked versions](Cargo.lock) in a fresh target directory.
The advisory goals on `bazel-lock-32x` are at least 2× CPython's speed
and at most 2× Rust's wall time.
