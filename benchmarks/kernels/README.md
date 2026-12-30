# Native kernels

These probes track the cost of common operations in Imre. CPython runs the
same [Python source](workload.py) that Imre compiles. The [Rust program](workload.rs)
uses the standard library. The default suite has no Python package dependencies.

From the repository root on Linux, build the compiler and runtime and run the
suite with the reference CPython interpreter.

```sh
cargo build --workspace --release --locked
python3.14 benchmarks/kernels/run.py --smoke --output benchmarks/local/smoke.json
python3.14 benchmarks/kernels/run.py --output benchmarks/local/kernels.json
```

Use a new output path per run. Override `--compiler`, `--runtime` or `--clang`
to select another build. Defaults are `target/release/imre`,
`target/release/libimre_runtime.a` and `clang-18`. The runner builds once with
Imre O3 and `rustc -O` from the active toolchain.

Pass `--codon /path/to/codon` to compare the same Python source against a
native Codon release build. Add `--applications` for road loading, two
shortest-path queries, three terrain sizes, dependency and incremental
planning, batches, the storage probes and a source tree search. This mode
retains any failed batch diagnostics and separately labels a Codon port
with explicit assertion messages as `batch_explicit`. The runner
uses all six engine orders. It records elapsed time for every process
and execution time for kernels that have an internal timer, along with
compiler and runtime hashes. See the [reproduction notes](../codon_native/ARCHITECTURE.md).

To isolate the effect of an allocator change, keep release builds from the
base and current revisions and run the following from the repository root.

```sh
python3 benchmarks/kernels/revisions.py \
  --base-compiler /base/imre --base-runtime /base/libimre_runtime.a \
  --compiler target/release/imre --runtime target/release/libimre_runtime.a \
  --alternate-runtime target/release/libimre_runtime_jemalloc.a \
  --samples 6 --output revisions.json
```

Use the same allocator in both primary runtimes. `baseline` and `current`
then measure the combined changes to the compiler and runtime. `alternate`
uses the current compiler with the third archive. All three compile the same
workload at O3. The runner checks each group against CPython outside the
timed samples and uses the same warmup, kernel sizes and six orders as the
three-engine comparison. Keep these measurements separate from Codon results.

## Baseline

[Linux CI](../../.github/workflows/ci.yml) reports kernel and application
timings in the job summary. Higher **CPython / Imre** means a larger speedup.
Lower **Imre / Rust** means less time relative to Rust. A positive change
against main means Imre took longer. Check the range of Imre samples before
attributing a difference to a code change.

Every workload should be at least as fast as CPython. Arithmetic and
single-string scans target 10× CPython's speed. Long prefix comparisons
target 5×. Both should take at most twice as long as Rust.
Million-entry `populate` variants target 2× CPython's speed.
For `churn`, `window` and `mixed_mutation`, the goals are at least 3×
CPython's speed and at most 1.3× Rust's time. Building the initial table
dominates `sparse_edits`, so only the CPython parity target applies there.
For applications, the target is at most
1.5× Rust's time. The report flags misses for each timing interval separately.

The report also compares equivalent spellings of the same operation. At
each input size, the slowest Imre **execution** median should be less
than 15% above the fastest. This comparison excludes startup and uses
all spellings in a group, even if a spelling is slower on CPython.

CI tries the three most recent successful pushes to main, newest first.
Each row needs the same CPU model, platform, reference tool versions, timing
code, sample order, workload sources, input and checksum. A dash means no
match. Missing artifacts and timing changes do not fail the job.

To include the dependency planner locally, follow CI's planner build steps and pass
`--planner /tmp/dependency-planner /tmp/imre-rust-reference/planner-i64`
to `run.py`. Add `--applications` to build and run the road router and source
search along with their Rust references on a generated grid and Imre's
pinned Ruff sources. Download `kernels.json` from a main run's `native-kernels`
artifact and reproduce the comparison with

```sh
python3.14 benchmarks/kernels/report.py benchmarks/local/kernels.json /path/to/main/kernels.json
```

## Reading the results

Each sample measures a **fresh process**. The runner measures wall time on a
monotonic clock from process launch to exit. This includes startup, input
construction, computation, output and shutdown. Compilation is excluded.
Applications keep their ordinary command-line interfaces and report wall time.

Each kernel also measures **execution** directly from dispatch to function
return. It includes input construction, computation and cleanup in the
function. It excludes argument parsing and printing. Python and Imre use
`time.time()` and Rust uses `Instant`. Python's clock can jump and its
floating-point timestamps have sub-microsecond precision. The runner
rejects negative durations and durations exceeding the enclosing wall time.
Smaller clock adjustments and scheduling delays can still affect samples.
The `startup` control has no execution row. Smoke inputs only check
correctness. No timings are pass/fail thresholds.

For integer dictionary builds and mutations, each implementation also runs
once with `--rss` after kernel timings finish. The process prints its own
Linux `VmHWM` from `/proc/self/status` after the workload. This measures
peak resident memory since exec, including the interpreter or runtime and
the probe itself. It excludes the parent runner's peak. The harness verifies
the checksum and records the approximate high-water mark in KiB. The report
displays MiB. These extra runs contribute no timing samples.

The runner pins itself and its children to the first permitted CPU, or one
chosen with `--cpu`. For each case it warms up all three programs once, then
measures all six execution orders. Each program runs twice in each position.
Use `--samples 12` for two cycles. The runner interleaves equivalent
spellings, reversing their order on alternate samples. Checksums must match
CPython on every run and agree within each group.
JSON includes raw times in nanoseconds, medians, order, tool versions,
CPU, revision, dirty status, and source and build hashes. Check the sample
spread before interpreting small differences.

| Kernel | Full workload and comparison |
| --- | --- |
| `startup` | Parse arguments and print zero. |
| `long_keys` | Update eight distinct strings with a common prefix. Width doubles from 512 to 2,048 bytes as passes double from 65,536 to 262,144. Each pass updates every key. |
| `frequency` | Count 4,096 short strings over 512 passes. Equal words appear in separate allocations. |
| `frequency_unique` | Construct a list of distinct strings beginning with `東京/`. Count 32,768 keys over 64 passes or 262,144 keys in one pass. Each pass adds an amount from 1 to 7. |
| `frequency_fresh`, `frequency_fresh_split` | Construct a fresh string on each of 262,144 updates over 4,093 distinct keys. Compare a single statement with a separate lookup and store. Both use Rust's entry API with owned strings. |
| `populate`, `populate_comp`, `populate_temp`, `populate_helper`, `populate_while` | Build a dictionary mapping each integer to itself, then sum the values. At 262,144 keys, compare a loop and a comprehension. At 1,048,576 keys, also try a temporary key, a helper returning the key and a `while` loop. The checksum must equal `n * (n - 1) // 2`. Rust collects from a range for the comprehension and uses an insertion loop for the other variants. |
| `churn` | Populate 4 or 32,768 integer keys, delete down to four, then replace the oldest survivor 65,536 times. A longer run starts with four keys and replaces one 1,048,576 times. |
| `window` | Keep 8,192 live keys while removing and inserting 262,144 times. XOR and an offset permute each block of 128 keys and exercise negative and positive keys. |
| `mixed_mutation` | Visit 8,192 scattered positive and negative keys in permuted order for 262,144 steps. Update a value in place every third step. Otherwise remove its key and reinsert it with an incremented value. Sum the squared values. |
| `sparse_edits` | Build 1,048,576 consecutive entries and replace 4,096 scattered keys with negative keys. Each replacement adds one to its value, so the sum must equal `n * (n - 1) // 2 + rounds`. |
| `histogram` | Count 4,093 precomputed indices over 512 passes using `bins[index] += 1`. One case always updates the same bin. The other steps through 256 bins in strides of 31. The checksum weights each count by its position, starting at one. |
| `global_counter` | Start a module counter at 19 and call a helper 8,388,608 times to update it. Increments cycle from 0 through 6. Rust keeps the counter in a thread-local cell. The sum fits in a `u64`. |
| `indexed`, `indexed_len`, `iterated` | Sum code points over 64 scans of 65,536 characters or one scan of 4,194,304 characters spanning one to four UTF-8 bytes. Python uses `range(size)`, `range(len(text))` or direct iteration. Rust builds a `Vec<char>` once for both indexed cases and uses `.chars()` for iteration. |
| `count_indexed`, `count_iterated` | Count `"x"` in a repeating `"xé漢🙂"` pattern with the same scan size. Python compares `text[i]` or the current character. Both use the same Rust reference, which filters `.chars()`. |
| `prefix_direct`, `prefix_named` | Compare `a[i]` and `b[i]` directly or via locals. The first difference follows a 65,536-character prefix of repeated `"Aé界🙂"`. Rust zips two `.chars()` iterators and passes the inputs through `black_box` on each of the 32 scans. |
| `prefix_short`, `prefix_early`, `prefix_empty` | Compare short ASCII paths, long Unicode strings differing at index 1, or an empty string paired with an emoji. |
| `prefix_skipped` | Check 512 false mask entries without reading either string. |
| `masked`, `masked_commuted` | Advance a 32-bit linear congruential generator 4,194,304 times, with literals on opposite sides of the operators. Both compare against Rust wrapping arithmetic. |
| `masked_xor`, `masked_xor_split` | Run a nonlinear 48-bit recurrence with multiplication and XOR as one expression or with named intermediate results. |
| `dependency_planner` | Parse, schedule and report 8,192 tasks from a layered graph generated with seed 42. The durations fit the checked `i64` Rust reference. Every complete output must match the independent planner oracle. |

In `long_keys`, Python reuses the exact string objects stored in the dictionary.
This rewards cached hashes and identity checks. Rust borrows the original
strings as `&str` and updates each count with one `HashMap::get_mut`. Its standard
hasher reads the key bytes on each probe, so doubling both dimensions
quadruples the bytes it hashes. `frequency` uses Rust's entry API and exercises
equality between different objects. These comparisons depend on the key
representation and hash strategy. Use the [application suite](../applications/README.md)
to assess performance across larger programs.

## Markdown escaping replay

With a Python virtual environment active and commit `eb4fdaf77` available locally, run

```sh
python -m pip install markdown-it-py==3.0.0 mdurl==0.1.2
python benchmarks/kernels/run.py --markdown --output benchmarks/local/markdown.json
python benchmarks/kernels/report.py benchmarks/local/markdown.json
```

The runner renders every tracked Markdown document at that commit and records
all 13,347 calls to `escapeHtml` in order. Only 208 calls change their input.
Imre compiles the function extracted from the installed package. The Rust
reference escapes UTF-8 bytes in one pass. Every launch must reproduce all
recorded return values, including empty tokens.

`markdown_all` replays every call 32 times. For escaping and joining the
preloaded tokens, the goal is at least 2× CPython's speed and at most twice
Rust's time. Rendering and I/O are outside this timer. The `markdown_fence`
control replays the 159 calls from fenced code blocks 256 times.
