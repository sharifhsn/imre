# Moving the runtime onto one parser

The [next stage](flat/README.md) moves Imre’s compiler and ty to the same
flat AST and measures fresh checks, live revisions, native builds and RSS.

Compare [f03ced460](https://github.com/sharifhsn/imre/commit/f03ced4607f1da2b89fc82a637bdae1462cc747e)
to [d4eab2658](https://github.com/sharifhsn/imre/commit/d4eab2658dc19b56963de5f62f99fd15b7036095).
Linux x86-64, Rust 1.101, Clang and LLD 18.1.8, Python 3.14.5. The CLI
and recheck example use the edit profile. Programs use O3 and each revision's
dist jemalloc library. These numbers describe a development build of Imre.

| Artifact | Before, bytes | After, bytes |
| --- | ---: | ---: |
| Debug runtime archive, system allocator | 173,678,140 | 158,717,568 |
| Dist runtime archive, jemalloc | 112,389,790 | 106,215,034 |
| Edit CLI | 125,810,448 | 125,888,984 |
| Linked 25-file program | 5,172,552 | 5,083,312 |

A single runtime parser removes old codegen, stdlib and AST dependencies.
The CLI still links the older semantic engine. It grew by about 79 kB.

## Paired revisions

[Six rounds](six.json) followed by [twelve rounds](twelve.json).
The same CPU ran both revisions in alternating order. The table uses the
second run and includes the first run's paired ratios for comparison.
Each ratio is the median of after/before within the round. Smaller is better.
Resident memory is the median process high-water mark in KiB. The live
compiler retains its process across edits. A build starts a new process,
with the largest child also contributing to the high-water measurement.

| Operation | Before, ms | After, ms | Paired ratio | First ratio | Before KiB | After KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Initial live check | 158.42 | 176.71 | 1.032 | 0.799 | 60,696 | 60,556 |
| Unchanged live check | 45.24 | 46.32 | 0.968 | 0.955 | 62,388 | 62,312 |
| Edited live check | 43.70 | 50.36 | 1.145 | 0.910 | 62,474 | 62,344 |
| Empty build cache | 1,881.63 | 1,997.59 | 1.002 | 0.860 | 180,722 | 173,014 |
| Executable hit | 25.10 | 30.40 | 1.049 | 1.007 | 17,868 | 18,180 |
| One leaf edited | 510.11 | 500.89 | 0.977 | 0.893 | 180,544 | 172,944 |

Memory during compilation and linked size improved. **No reliable speedup**
is established. Edited live checking changed direction and the executable
hit regressed slightly in both batches. The second run split those hits
six wins apiece. Other CPU work and host scheduling varied. Cold means a
new process or empty build cache, with the filesystem cache uncontrolled.

The first changed dependency rebuild took 146 s for the CLI and peaked at
2,226,244 KiB. The old dist runtime build took 131 s at three jobs and
1,310,452 KiB. The new one took 155 s at two jobs and 1,261,064 KiB.
These Rust builds reused dependencies and had different CPU budgets.
Keep ordinary edit times separate in [iteration notes](../../../../../docs/iteration.md).

## Reproduce

Use an isolated checkout and target directory for each revision. Build
`cargo build --locked --profile edit -p imre-compiler --bin imre --example recheck`
and `cargo build --locked --profile dist --target x86_64-unknown-linux-gnu
-p imre-runtime-jemalloc`. Use an eligible system Clang 18 or the same
bundled toolchain beside each CLI. Explicit `--clang` and loader overrides
disable the cache. The harness checks the actual miss, hit and invalidation,
executes each result and checks the answer changes from 660 to 661. Each of
24 imported files has a 16-function chain and a wrapper. The only edit changes
one integer default, and generation happens outside the timed intervals.

Set `OLD` and `NEW` to the two target directories. From the checkout with
the [harness](../../../../frontend_revisions.py), run

```bash
runtime=x86_64-unknown-linux-gnu/dist/libimre_runtime_jemalloc.a
for rounds in 6 12; do
  taskset -c 1 python3.14 -IB benchmarks/frontend_revisions.py \
    --before "$OLD/edit/imre" "$OLD/edit/examples/recheck" "$OLD/$runtime" \
    --compiler "$NEW/edit/imre" --recheck "$NEW/edit/examples/recheck" \
    --runtime "$NEW/$runtime" --rounds "$rounds" --output "paired-$rounds.json"
done
```

## Precomputed stub index

The old Rust implementation replays vendored declarations in creation
order and rebinds handles to the active Salsa database. Arbitrary
cross-file indices cannot be reused. Keep an independent measurement for
this feature before changing ty. One warmup pair, alternating order, CPU 2,
edit CLI at d4eab2658 and `check SOURCE --reachable-only`. Compare the
default to `TY_PREINDEX_DISABLE=1`. Check one run first with
`TY_PREINDEX_VERIFY=1 TY_PREINDEX_LOG_MISSES=1`. Times cover a complete
fresh CLI process, outside the file generation step.

| Source | Pairs | Enabled wins | Enabled ms | Disabled ms | Disabled / enabled | Enabled KiB | Disabled KiB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| [Go](go-index.json) | 12 | 6 | 487.25 | 507.15 | 1.015 | 69,468 | 67,996 |
| [Small](small-index.json) | 30 | 25 | 47.67 | 55.40 | 1.151 | 61,430 | 60,282 |

Go is the same upstream [source](../go/README.md). The miss log included
`random`, `_random`, `math` and `time`. The small input is
`tests/fixtures/unions/delete_text.py`. Each JSON row holds wall milliseconds
and peak KiB for each policy, plus CPU milliseconds for the small input.
Small-file latency justifies retaining or replacing this capability. The Go
timings alone do not establish a gain.
