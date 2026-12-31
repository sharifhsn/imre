# Python package consumers

[These programs](cases.toml) call public APIs from [20 pinned PyPI wheels](requirements.txt).
They include packaging tools, parsers and text and number conversions. We chose the
examples by hand, including both working and previously rejected calls. The score
counts packages with at least one working example. It doesn't measure how much of
each package works or predict compatibility across PyPI.

Run from the repository root with CPython 3.14, pip and `rustc`.

```sh
cargo build --workspace --release --locked
python3.14 benchmarks/packages/run.py --output benchmarks/local/packages.json
```

The first run downloads pure Python wheels into `benchmarks/local/packages`.
Use `--cache DIR` to share a cache between checkouts. Use `--offline` to reuse it
without contacting an index. Each run installs the wheels into a fresh directory,
checking their SHA-256 hashes and disabling source builds. Review new wheels before
changing the pins. The programs execute third-party code.

The runner gives CPython the installed directory through `PYTHONPATH` with
`-P -S` and gives Imre the same directory through `--site-packages`. Each program
must reproduce the recorded stdout, exit successfully and have empty stderr.
Imre checks reachable definitions and builds standalone executables at `-O3`.

When a case requires an intrinsic, the runner also checks, builds and runs a
separate `.standalone` case without `--site-packages`. CPython still uses the
same pinned wheel as the oracle. The installed package can shadow the intrinsic,
so a refusal for the installed source is reported separately. For example,
`tomli-w.dumps.standalone` must pass even when `tomli-w.dumps` is refused.
Neither a refusal nor a standalone pass counts as compiled wheel source.

- `wheel` means the program passed and checking it without the wheels failed.
- `intrinsic` means Imre can check the program even without the wheels, as with
  `tomli_w.dumps`. These calls don't count toward the package score.
- `refused` means the compiler returned a source location and a diagnostic.
  Cases marked `required` must keep passing. Use `--baseline` to measure an older
  compiler with `--compiler PATH` before it supported those calls.

A compiler crash, missing diagnostic location, failed build after a successful
check or incorrect output fails the run even with `--baseline`.

Timing starts after one untimed run per engine. The runner rotates the order
of fresh processes and checks every result. The JSON report includes all wall times
in milliseconds and the ratio of CPython's median to Imre's. Use `--samples N`
to change the number of runs per engine (default 4). Timings include startup and
imports and exclude compilation. Single-call examples mainly measure startup.

`inflection.underscore` and `mdurl.encode` each transform eight inputs 5,000
times. The identifiers mix acronyms, digits and separators. The URLs include
Unicode, valid escapes and malformed escapes. Each program prints the distinct
examples and the total length of the 40,000 results.

The byte workloads read a 256 KiB file generated with `Random(0).randbytes`
before timing. [Base58](base58.rs) encodes 16,384 separate 16-byte identifiers.
[FNV-1a](fnv1a.rs) hashes 8 MiB in 32 passes, using each result as the next seed.
The runner builds both Rust references with `rustc -O`, checks their output
against the same examples and reports `imre_over_rust`, the ratio of median
Imre time to median Rust time. Both include reading the input file.
Timings are informational and do not gate CI.
