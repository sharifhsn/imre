# Standard library compatibility

The Linux CI job reports how many small Python programs compile and match
CPython. Its `native-stdlib` artifact includes the program, verdict and any
diagnostic for each case. To reproduce the report from the repository root,
use Linux, CPython 3.14.5 and Clang 18.

```sh
cargo build --workspace --release --locked --features imre-compiler/verify-ir
python3.14 benchmarks/stdlib/run.py --output stdlib.json
```

## What counts

| Sample | Total | [Milestone 11](https://github.com/astral-experiments/imre/commit/552b7be6baeaa320dea2409d1b52ce096cdf5995) | [Milestone 12](https://github.com/astral-experiments/imre/commit/f99d5351870b344349a562ce8065ec7b1180148e) | Milestones 13–14 | Milestones 15–17 |
|---|---:|---:|---:|---:|---:|
| Bare imports | 194 | 96 | 98 | 98 | 99 |
| [Calls](calls.toml) | 125 | 46 | 117 | 122 | 122 |
| [Examples](examples.toml) at module scope | 60 | 31 | 38 | 50 | 57 |
| The same examples in functions | 60 | 31 | 38 | 50 | 57 |

The 54/60 target for everyday examples applies separately at each scope.
Milestone 15 adds three TOML cases, three SQLite cases and CSV dictionary
reading. The remaining refusals are writing through `gzip.open`, BLAKE2
digest size and the JSON `parse_int` callback. See the
[subset reference](../../docs/subset.md) for restrictions and the
[sales import fixture](../../tests/fixtures/files/import_sales.py) for
a program combining all three libraries.

The import survey runs only `imre check`. It covers names without a leading
underscore in `sys.stdlib_module_names`, including platform-specific modules.
An unused import can compile even if a particular member is unavailable.

The call survey exercises one set of arguments and one use of the result for
each public function in `heapq`, `json`, `math`, `re` and `statistics`, and
each public callable in `itertools`. The examples cover three tasks in each
of 20 modules. The function variant moves the task into `main()`, leaving
imports and the already decorated cache example at module scope.

All calls and examples must run on CPython, including those Imre refuses.
Each accepted program is built separately at optimization level 3 and run as
a native executable. Both runs must exit successfully and agree on stdout,
stderr and the output files in these examples. Gzip contents are compared
after decompression. The `gamma` and `lgamma` probes allow a relative error
of 1e-15 for differences in the platform math library.

The samples overlap and give every case equal weight. They cannot estimate
the fraction of all stdlib usage that Imre supports. Track performance and
broader compatibility in the [application](../applications/README.md) and
[upstream script](../oss/README.md) suites.

## Updating expectations

Every case outside [refusals.txt](refusals.txt) must pass. Listed cases must
fail `imre check` with a source-located diagnostic. A compiler crash, linker
error, timeout or incorrect output always fails the job. When new support
lands, rerun with `--promote` and review the removed refusals. This option
cannot add a refusal or write changes while there are failures.
