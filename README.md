# <img src="docs/assets/imre-mark.svg" width="24" height="24" alt=""> Imre

> [!IMPORTANT]
> Public main is undergoing a [breaking compiler rewrite](docs/rewrite/architecture.md).
> Start with the [native build and test instructions](docs/rewrite/native.md).
> See the [current support and verification record](docs/rewrite/status.md).
> The examples, build instructions and historical results below describe
> [the pre-rewrite compiler](https://github.com/sharifhsn/imre/tree/pre-rewrite-2027-01-01)
> until individually revalidated.

Imre compiles a subset of Python ahead of time into standalone native programs.

> [!WARNING]
> This README includes human edits. The original code, PR summaries, and additional
> documentation were authored entirely by GPT-6 Astra in [Codex](https://openai.com/codex/).
>
> Imre implements only a small part of Python and its standard library,
> with no guarantee of future development or maintenance. Use at your own risk.

## Fork targets

All targets start with the same native-only Python subset. Each backend can
reject additional operations. LLVM is the default. Build the extra backends
with `cargo build --locked -p imre-compiler -p imre-runtime --features cranelift,managed-dotnet`.

| Command | Purpose |
| --- | --- |
| `imre check app.py --all-blockers` | List native compilation failures across imports. Add `--blockers-json report.json` to save the report. |
| `imre explain app.py` | Trace integer operations through [typed IR](docs/tir.md) and LLVM. |
| `imre build app.py --target cranelift -o app` | Compile the supported integer subset with Cranelift. |
| `imre build app.py --target dotnet -o app` | Package an assembly with the [.NET 11 SDK](docs/dotnet.md). |
| `bash wasm/hello.sh wasmfx app.py` | Build for [WASI](wasm/DESIGN.md) with the toolchain configured in `wasm/env.sh`. |

The compiler and runtime use [one revision of Ruff and ty](https://github.com/sharifhsn/ruff/commit/591ce9d856ba5c02ddc33de5245d77cdc51380cf)
with [arena-backed syntax](docs/python_ast.md#compiler-syntax-and-incremental-analysis).
The compiler embeds a Python 3.14 stub index. Regenerate it with
[`tools/preindex-blob.sh`](tools/preindex-blob.sh) after changing the pin.
Earlier benchmark reports refer to their original compiler revisions.
The [compiler goals and acceptance criteria](docs/compiler_goals.md)
describe the current priorities and how to verify changes.

## Installation

Install Imre on Linux or macOS with:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://labs.astral.sh/imre/install.sh | sh
```

On Linux, Imre requires x86-64 or ARM64 with glibc 2.39 or newer.
On macOS, it requires Apple Silicon and the Xcode Command Line Tools.

You can distribute the executable produced by `imre build` without the
compiler, toolchain, or Python.

To build from source, install the pinned [Rust toolchain](rust-toolchain.toml)
and Clang. From the repository root, build the compiler and runtime together.

```sh
cargo build --workspace --release --locked
export PATH="$PWD/target/release:$PATH"
imre --version
```

## Getting started

Save the following program as `totals.py`.

```python
from sys import argv


def total(quantities: list[int]) -> int:
    result = 0
    for quantity in quantities:
        result += quantity
    return result


print(f"Total: {total([int(value) for value in argv[1:]])}")
```

Compile and run it in one command.

```console
imre run totals.py -- 10 20 12
Total: 42
```

Use `imre check --watch totals.py` to see diagnostics as you edit the script or its imports.

Use `imre build` to create a standalone executable.

```console
imre build totals.py
./totals 10 20 12
Total: 42
```

## Language support

This program lists everyone who scored at least eight points, sorted by name.

```python
from dataclasses import dataclass


@dataclass
class Result:
    name: str
    score: int


def finalists(results: list[Result], cutoff: int) -> list[str]:
    return sorted(result.name for result in results if result.score >= cutoff)


results = [Result("Mira", 8), Result("Jo", 4), Result("Ada", 10)]
print(", ".join(finalists(results, 8)))  # Ada, Mira
```

Imre resolves both fields at compile time. It also supports checked integer
arithmetic with arbitrary precision, typed containers and selected standard
library operations.

- [Supported language and library operations](docs/subset.md)
- [Compiler design](docs/design.md)
- [Building native extensions](docs/extensions.md)

## Performance

The goal is to run much faster than CPython and approach Rust performance on
compute-heavy tasks. See the [kernel benchmarks](benchmarks/kernels/README.md)
and [application benchmarks](benchmarks/applications/README.md) for comparisons.

## Testing

Run the Rust tests from the repository root.

```sh
cargo test --workspace --locked
```

The [test guide](tests/README.md) explains how to run the native programs
at optimization levels 0 and 3, compare them with CPython and check errors
for unsupported code.

## License

Imre is licensed under either of

- Apache License, Version 2.0, ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Code adapted from CPython retains the
[Python Software Foundation License](crates/imre-runtime/native/PSF-LICENSE).
Vendored example code retains its original license. The Base45 codec uses
[BSD-2-Clause](examples/base45_codec/upstream/LICENSE), and the Luhn checksum
library uses its [upstream license](examples/luhn_checksum/upstream/LICENSE).

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Imre
by you, as defined in the Apache-2.0 license, shall be dually licensed as above, without any
additional terms or conditions.
