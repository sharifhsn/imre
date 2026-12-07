# Payload size and cold start: Imre vs Pyodide

Measured on 2026-12-07 with `wasm/bench/bench.sh`, which reproduces every
number here. Imre output is compiled wasm: the program is compiled ahead of
time to WebAssembly and linked with the runtime. There is no interpreter and
no bytecode.

## Programs

All three print the same output as CPython 3 in every toolchain measured
(checked by `bench.sh`):

- `wasm/examples/hello.py`: ints, bigints, a generator.
- `wasm/examples/fibers.py`: an asyncio TaskGroup.
- `wasm/examples/records.py`: `re` + `dataclasses` + `json`.

## Results

"Shipped" means everything that must be delivered to run the program.

- **Imre:** one `.wasm` file holding the runtime, the program and the fiber
  backend, release build, after `wasm-opt -Oz --strip-debug`.
- **Pyodide 314.0.8:** `pyodide.asm.wasm`, `pyodide.asm.mjs`, `pyodide.mjs`,
  `pyodide-lock.json` and `python_stdlib.zip`. No program loads a package.

| program | toolchain | shipped | gzip -9 | brotli 11 | cold start, median (min–max) of 7 |
| --- | --- | ---: | ---: | ---: | --- |
| hello | Imre, stack switching | 3.1 MiB | 1.3 MiB | 897 KiB | 239 ms (232–244) |
| hello | Imre, Asyncify | 3.9 MiB | 1.6 MiB | 1.1 MiB | 768 ms (727–819) |
| hello | Pyodide | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1622 ms (1547–1646) |
| fibers | Imre, stack switching | 3.1 MiB | 1.3 MiB | 901 KiB | 281 ms (262–287) |
| fibers | Imre, Asyncify | 3.9 MiB | 1.6 MiB | 1.1 MiB | 816 ms (763–906) |
| fibers | Pyodide | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1592 ms (1571–1624) |
| records | Imre, stack switching | 3.7 MiB | 1.5 MiB | 1.1 MiB | 416 ms (395–436) |
| records | Imre, Asyncify | 5.2 MiB | 2.0 MiB | 1.4 MiB | 1396 ms (1366–1530) |
| records | Pyodide | 12.9 MiB | 6.1 MiB | 5.2 MiB | 1576 ms (1542–1644) |
| any | CPython 3.15.2 WASI (`python.wasm` + `lib/`) | 42.5 MiB | 14.6 MiB | 9.1 MiB | not run |

Under brotli, the stack-switching build is 4.9–5.9× smaller than Pyodide
and the Asyncify build 3.6–4.8× smaller. Under gzip the factors are
4.0–4.8× and 3.0–3.9×.

Pyodide's payload breaks down as:

| file | raw | brotli |
| --- | ---: | ---: |
| `pyodide.asm.wasm` | 9.2 MiB | 2.6 MiB |
| `pyodide.asm.mjs` | 1.2 MiB | 202 KiB |
| `python_stdlib.zip` | 2.4 MiB | 2.4 MiB |
| `pyodide-lock.json` | 116 KiB | 21 KiB |
| `pyodide.mjs` | 17 KiB | 6 KiB |

Pyodide's stdlib zip is already compressed, so it barely shrinks.

## Where Imre's bytes go

`hello.py`, stack-switching build, 3.1 MiB after `-Oz`:

- **Data section, 1.8 MiB:** read-only constants. Not attributed per crate.
- **Code section, 1.4 MiB:** attributed from the unstripped release module's
  function names by `wasm/bench/wasm_sizes.py` (1.6 MiB of code before
  `-Oz`):

| owner | code bytes (before -Oz) |
| --- | ---: |
| Imre runtime | 633 KB |
| `ruff_python_parser` + `ruff_python_ast` | 354 KB |
| `regex_syntax` | 174 KB |
| Rust std/core/alloc | 152 KB |
| `num_bigint` | 92 KB |
| wasi-libc and C libraries | 36 KB |
| the Python program itself | 1.8 KB (3.1 KB fibers, 4.9 KB records) |

The program's own code is a few KB. Nearly all of the payload is the runtime
and the crates it links. `records.py` also pulls in `regex_automata`
(426 KB) and `aho_corasick`.

Two size wins are visible but not attempted here:

- The Python parser (about 350 KB) and `regex_syntax` are linked into every
  program.
- The data section is not yet attributed.

Release modules before stripping are about 55 MiB, almost all DWARF.

## Fairness and caveats

- **Scope:** Imre compiles typed Python programs only. It has no `eval`, no
  dynamic import and no C extensions, and its typed regex API is narrower than
  `re`. `records.py` had to be written within those limits: literal group
  indices, concrete JSON types. Pyodide runs any Python and ships numpy and
  hundreds of other packages. These numbers compare the deployment cost of
  programs both can run. They do not compare capability.
- **Hosts differ:**
  - Imre runs under wasmtime 48 with `-C cache=n`, so each start compiles
    the module with Cranelift.
  - Pyodide runs under Node v22.14.0. Its `asyncio.run` needs JavaScript
    Promise Integration, so Pyodide runs use `--experimental-wasm-jspi`, the
    flag Node 22 needs. Without it, `fibers.py` fails with "WebAssembly stack
    switching not supported in this JavaScript runtime".
  - Startup is measured with hyperfine: 1 warmup and 7 runs, one machine
    under ordinary load.
- **Backends:** the stack-switching build needs wasmtime's experimental
  `-W stack-switching`. The Asyncify build runs on plain wasmtime but is
  larger and slower to start, because Asyncify instruments the code.
- **CPython WASI:** the official build was downloaded and measured, but not
  run. Running the downloaded `python.wasm` was declined in this session's
  permissions.
- **Not measured:** py2wasm (Wasmer/Nuitka) and MicroPython were not tried,
  for the same reason: each would mean executing another downloaded
  toolchain.

## Reproduce

    wasm/bench/bench.sh        # RUNS=7 by default

It downloads Pyodide with `npm pack`, so no install scripts run. It fetches
CPython WASI from github.com/brettcannon/cpython-wasi-build into
`wasm/bench/cache/` (gitignored). It builds every program on both backends,
checks each output against `python3`, and writes `wasm/bench/out/report.md`
and `results.json`.
