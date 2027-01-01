# Reusing Ruff expression views

After [migrating the frontend](../README.md), the checker sometimes
projected the same child or resolved the same identifier many times.
[17ddaeeef](https://github.com/sharifhsn/imre/commit/17ddaeeef9589f32b4ea7a39a3959607906d09e7)
reuses the views within a visit and tests whether the current function
has a class receiver before examining its argument. There is no global
AST cache or new dependency on a particular source file.

## Instruction counts

Callgrind measured one fresh `check --reachable-only` of Go in each edit
build. Function counts are exclusive. Use the exact symbols below when
comparing traces, since Callgrind can split recursive frames.

| Measurement | First flat build | With reuse |
| --- | ---: | ---: |
| Total | 702,872,064 | 665,414,826 |
| `NamePool::at_unchecked` | 11,224,611 | 7,987,210 |
| `Checker::is_class_receiver` | 2,094,302 | 198,516 |
| `Checker::call_with_key_view` | 2,275,729 | 1,631,869 |

The reduction of 37,457,238 instructions recovers 32.8% of the
increase over the earlier tree frontend (588,739,469). It leaves
a 13.0% gap. The original flat executable is from
[c0cad481d](https://github.com/sharifhsn/imre/commit/c0cad481dc11b599f90436bda4707b973118a8d4).
The intervening change to truth-only returns runs during optimization
and does not run in these checks.

## Process measurements

| Input | Pairs | Median wall ms before / after | CPU ms before / after | Peak KiB before / after | Paired wall ratio | Faster |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| [Go](go.json) | 14 | 811 / 1,826 | 803 / 1,742 | 77,776 / 77,808 | 1.265 | 4 |
| [Go repeat](go-repeat.json) | 24 | 1,450 / 897 | 1,136 / 732 | 77,898 / 77,808 | 0.675 | 20 |
| [Black entry](black.json) | 4 | 50,637 / 51,346 | 47,527 / 43,518 | 165,932 / 165,912 | 1.032 | 2 |

The two Go batches reversed direction despite using the same executables
and alternating the order. The process timings on this host are too
variable to infer a wall-time benefit. Black still reached the identical
diagnostic for the conditional import of `Android` in platformdirs. This
measures the frontend up to that point only.

Follow the [frontend recipe](../README.md#reproduce) with the two
linked builds. Repeat the Go command with `--rounds 24` for the second
batch. Ordered samples include executable hashes, exit status and CPU
affinity.
