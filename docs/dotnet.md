# Experimental .NET target

See the [support ledger](dotnet-support.md) for design assumptions,
compatibility results and the packaged telemetry benchmark.

The `managed-dotnet` Cargo feature enables `imre build --target dotnet`.
The standard Imre build continues to target native code. Imre checks the
Python source and lowers supported operations through the managed adapter.
[Cilly](https://github.com/sharifhsn/cilly), created by Michał Kostrubiec
(FractalFir), verifies the managed IR and writes the .NET assembly.

## Build and run telemetry

Use this workspace’s Rust toolchain for the managed compiler and a
.NET 11 SDK for packaging. Run the resulting app with a .NET 11 runtime.
The `DOTNET` environment variable can select an SDK executable by path.
From the root of the fork:

```console
cargo build --locked -p imre-compiler --features managed-dotnet,verify-ir
target/debug/imre build examples/telemetry_comparison/__main__.py --module-root examples --target dotnet -o target/telemetry
dotnet target/telemetry/telemetry.dll report examples/telemetry_comparison/sample/reference.txt examples/telemetry_comparison/sample/observed.txt target/telemetry-report.txt 3 1
```

The build command creates a new output directory with the app DLL, its
runtime configuration and `Imre.Managed.dll`. Keep the three files together.
The .NET host runs the assembly's own CLR entry point. The first argument
after the DLL selects `report`, `alert`, `within` or `latest`, using the
[original telemetry arguments](../examples/telemetry_comparison/README.md).
The sample report prints `OK` and `60` on separate lines.

The managed target is experimental and accepts file entry points with a
finite checked module graph. Its value representations and runtime services
cover the demonstrated workloads. Managed package builds require a new output
directory. Native toolchain options and native extensions belong to the
native backend. The CLI demonstration targets the process interface. Stable
public C# record types and Python source-level debugging are separate work.


### NativeAOT package

With the .NET 11 SDK and its NativeAOT build prerequisites, choose the
experimental `dotnet-aot` target when you want an executable for the
build host. Imre verifies and emits the same managed assembly, then the
.NET SDK compiles it ahead of time. The package includes the native
executable alongside the managed bundle. Run the executable directly.

```console
target/debug/imre build examples/telemetry_comparison/__main__.py --module-root examples --target dotnet-aot -o target/telemetry-aot
target/telemetry-aot/telemetry-aot report examples/telemetry_comparison/sample/reference.txt examples/telemetry_comparison/sample/observed.txt target/telemetry-report.txt 3 1
```

The executable includes the .NET runtime. For a portable managed bundle,
use `--target dotnet`. NativeAOT packaging has been verified on Linux
x86-64.

### Profile-guided GC settings

The .NET workstation GC starts with small budgets. On the development host
these are 16 MB for small objects and 3 MB for the large object heap. A
short program whose large lists or dicts stay alive past that budget takes
one blocking, compacting collection over everything it has built. A bundle
can instead start inside a no-GC region sized by two runtimeconfig
properties, `Imre.NurseryBytes` and `Imre.NurseryLohBytes`. The region is
off by default. Whether it helps depends on how much of the allocation
survives, so measure it on an input that represents production:

```console
DOTNET=/path/to/dotnet scripts/imre-dotnet-gc-profile.py target/inventory --workdir prod-sample/ -- stock.txt orders.txt report.txt
```

The script runs the program once with default settings and once inside a
large region to measure its allocation. It then times the default against
a region sized to that allocation, with 25% headroom, and keeps the region
only when it is reliably faster. Add `--apply` to write the decision into
the bundle's `runtimeconfig.json`. Its decision is only as good as the
input; don't train it on your benchmark input.

## Compare against CPython and native Imre

Build the same sources with Imre's native target, then run the original
telemetry validator through the .NET entry point. These native commands
use Clang 19 on Linux x86-64:

```console
cargo build --locked -p imre-compiler -p imre-runtime
target/debug/imre build examples/telemetry_comparison/__main__.py --module-root examples --runtime target/debug/libimre_runtime.a --clang clang-19 --target x86_64-unknown-linux-gnu --opt-level 2 -o target/native-telemetry
python3 -B benchmarks/telemetry_dotnet_validate.py target/telemetry/telemetry.dll --native target/native-telemetry
```

The validator checks exit status, stdout, stderr, the report contents, and
filesystem effects against the same inputs for all three engines.
To check or time the NativeAOT executable, use the same harnesses with
`--aot`:

```console
python3.14 -B benchmarks/telemetry_dotnet_validate.py target/telemetry-aot/telemetry-aot --aot --native target/native-telemetry
python3.14 -B benchmarks/telemetry_dotnet_benchmark.py target/telemetry-aot/telemetry-aot --aot --native target/native-telemetry --output target/telemetry-aot.json
```

## Local verification on December 5, 2026

The app was built from the unchanged telemetry sources at upstream Imre
`c5e6864`, using cilly `b05b4e2`, Rust nightly `330d31712` and the .NET SDK
10.0.404. With CPython 3.14.5, .NET 10.0.15 and native Imre, all
**258 cases and the Linux `/dev/full` case passed**. The sample reports
returned `60`, `1`, `0` and `1040` for `report`, `alert`, `within`
and `latest` respectively.

Two builds to different directories produced byte-identical files. A relocated
package ran all four modes with only the .NET runtime installed. Unsupported
floating-point input and a missing SDK both failed before creating an output
directory. Packaging over an existing directory rejected the request and
preserved the existing assembly.

### Default workspace

The upstream main-check and PR-check commands were run locally with Rust
1.98.1, Clippy 0.1.98, CPython 3.14.5 and Aster’s Cargo 1.98.0 wrapper.
The baseline test comparison used the earlier local path dependency with
.NET outside `PATH` and the managed feature disabled. This checkout includes the optional Cilly source in [vendor/cilly](../vendor/cilly/). The native
compiler rejected `--target dotnet` with a feature
diagnostic, and its native telemetry binary passed the same differential
comparison.

```console
cargo fmt --all --check
cargo check --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

Formatting, the workspace check and strict Clippy passed. The fork carries two
small lint fixes for warnings reproduced on clean upstream. The default test
command failed at the same point on both revisions. Both passed the 23 AST
tests, then recorded 928 passes, 144 failures and one ignored test in the
compiler crate. Every reported test had the same result on both revisions.
The native-only policy rejects object-runtime operations that many of these
tests expect to succeed. This is a local verification result. Hosted jobs
remain to be run when the fork is shared.
