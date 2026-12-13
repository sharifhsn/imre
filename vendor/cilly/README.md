# cilly

[![CI](https://github.com/sharifhsn/cilly/actions/workflows/ci.yml/badge.svg)](https://github.com/sharifhsn/cilly/actions/workflows/ci.yml)

A Rust library for building, verifying and emitting managed .NET assemblies.
Cilly also provides a versioned IR for separate compilation and a linker used
by the Rust CLR backend.

Michał Kostrubiec (**FractalFir**) created cilly as part of
[rustc_codegen_clr](https://github.com/FractalFir/rustc_codegen_clr). This
standalone repository carries forward his work and that of the other upstream
contributors. It preserves cilly's path history from
[Sharif's fork at the extraction revision](https://github.com/sharifhsn/rustc_codegen_clr/tree/0d4ef4414dd9fe0e300a7c502fd61e5a97454b84/cilly)
and the original [MIT](LICENSE) and [Apache-2.0](LICENSE-Apache) license texts.

## Emit a DLL

Use the nightly pinned in `rust-toolchain.toml`. A Rust client can select a
revision of this repository in its `Cargo.toml`.

```toml
[dependencies]
cilly = { git = "https://github.com/sharifhsn/cilly", rev = "fc86ac2f7da10d99779e9472e1f20991164e2352" }
```

The [Rust example](examples/emit_dll.rs) defines public static methods,
including a forward call, and writes the verified image to disk.

```rust
let image = asm.emit_dll(DotnetRuntime::Net11, "Formulas", Some("Demo.Api"))?;
std::fs::write("Formulas.dll", image)?;
```

The assembly identity is `Formulas`, the module filename is `Formulas.dll`, and
C# can call the method as `Demo.Api.Answer()`. Verification and PE target
errors are returned as `PeEmissionError`. For a Portable PDB or a custom
module filename, use `Assembly::verify_for_export` and
`ExportReadyAssembly::try_render_pe`.

With uv and a .NET 11 SDK installed, run the external crate and its C# caller
from a checkout.

```console
$ uv run scripts/dev.py managed
Demo.Api.Answer() = 42
```

## Development

Build the library and binaries with `cargo build --locked`. Run the same
checks as CI with `uv run scripts/dev.py check`. Generate the API reference
with `cargo doc --locked --no-deps --lib --open`.

The `cilly-runtime-profile` crate contains the runtime enum shared with the
backend. Its serialized order is part of artifact ABI v11. See the
[library contract](docs/library-contract.md), [project roadmap](docs/ROADMAP.md),
[contribution and release guide](CONTRIBUTING.md), [changelog](CHANGELOG.md)
and [consumer verification results](docs/verification/2026-12-05-standalone.md).
