# <img src="docs/assets/imre-mark.svg" width="24" height="24" alt=""> Imre

Imre compiles a subset of Python ahead of time into standalone native programs.
It infers types where it can and uses annotations as contracts. If an operation
needs the general Python object runtime, compilation fails. There is no fallback
to an interpreter.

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

The fork pins [Ruff and ty](https://github.com/sharifhsn/ruff/commit/c91f079db0180640f810e6675b95bff818f72480)
and embeds a Python 3.14 stub index. Regenerate it with
[`tools/preindex-blob.sh`](tools/preindex-blob.sh) after changing the pin.
Earlier benchmark reports refer to their original compiler revisions.

## Installation

Install Imre on Linux or Apple Silicon macOS with the shell installer.
If you're upgrading from 0.1.x, see the [native-only migration guide](docs/native-only.md).

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://labs.astral.sh/imre/install.sh | sh
```

Linux releases require glibc 2.39 or newer on x86-64 or ARM64. The installer
places Clang 18, LLD 18, and their link inputs in `imre-toolchain/` beside
`imre`. On Apple Silicon macOS, install the Xcode Command Line Tools.

You can distribute the executable produced by `imre build` without the
compiler, toolchain, or Python.

To build from source, install the pinned [Rust toolchain](rust-toolchain.toml)
and Clang. From the repository root, build the compiler and runtime together.

```sh
cargo build --workspace --release --locked
export PATH="$PWD/target/release:$PATH"
imre --version
```

Imre defaults to native optimization level 3. Set `IMRE_DEFAULT_NATIVE_OPT_LEVEL`
to 0, 1, 2, or 3 when building the compiler to choose a different default.
The compiled-in default also applies to isolated Python invocations (`-I`).

On Linux, a source build uses `/bin:/usr/bin` to find Clang and its linker
when the calling environment omits `PATH`. To install against tools elsewhere,
set `IMRE_DEFAULT_TOOL_PATH` when building Imre, either in the build environment
or in Cargo's `[env]` configuration. Use colon-separated absolute directories
containing Clang and the linker. An explicit runtime `PATH` takes precedence.
This search path applies only to the compiler subprocess.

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

Use `imre build` to create a native executable in the current directory. You can then run `./totals` directly.

```console
imre build totals.py
./totals 10 20 12
Total: 42
```

## Language support

Imre compiles a restricted subset of Python into native executables that run
without a Python installation. This program prints the names of everyone who
scored at least eight points, in alphabetical order.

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
library operations. A module being importable does not imply that every
operation in it is supported.

- [Native-only compilation and migration](docs/native-only.md)
- [Supported language and library operations](docs/subset.md)
- [Compiler design](docs/design.md)
- [Building native extensions](docs/extensions.md)

## Performance

The goal is to run much faster than CPython and approach Rust performance on
compute-heavy tasks. Compilation alone cannot guarantee a speedup. Both
indexed scans and direct iteration over a Unicode string run in linear time.
Use `for char in text` when the index is unnecessary to avoid building
[character offset metadata](docs/subset.md#conditional-expressions-and-sequence-access).

[Kernel benchmarks](benchmarks/kernels/README.md) track dictionary, Unicode and
integer workloads against CPython and optimized Rust on each PR and main build.
The [application benchmarks](benchmarks/applications/README.md) compare Python
CLIs with Rust implementations and validate their output. The published
measurements predate the native-only transition. Run the benchmarks against
your build to measure current performance.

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
