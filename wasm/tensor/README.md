# `_imre_tensor` prototype

Can compiled Python hold, pass and return a native tensor object whose
kernels live in Imre's runtime? This is the de-risking step for M1 in
[NORTH-STAR.md](../NORTH-STAR.md).

`_imre_tensor` is a private intrinsic module (stub:
`crates/imre-compiler/src/analysis/_imre_tensor.pyi`). It is a native type,
`Type::Tensor`, not a dynamic provider: dynamic providers such as `_bz2` are
reachable only from the general-purpose runtime, and a compiled program that
imports one falls back to it. Kernels are in
`crates/imre-runtime/src/objects/tensor.rs`: dense row-major float32 with
`zeros`, `from_bytes` (little-endian float32), `get`, `set`, `rows`, `cols`,
`matmul`, `add` (same shape, or one row broadcast as a bias), `relu` and
`argmax_row`.

## The check

`make_ref.py` builds a 784-128-10 MLP in torch (seed 0) and writes a 64x784
input batch, the weights and torch's logits as float32 files. `mlp.py` runs
the same forward pass with `_imre_tensor` and compares argmax and logits.

```sh
# torch reference (any Python with torch; data is deterministic)
python wasm/tensor/make_ref.py wasm/build/tensor-ref
# native
target/release/imre build wasm/tensor/mlp.py -o /tmp/mlp && /tmp/mlp wasm/build/tensor-ref
# WASI 0.2 component, asyncify fibers, under wasmtime
IMRE_WASI_TARGET=wasm32-wasip2 wasm/hello.sh asyncify wasm/tensor/mlp.py wasm/build/tensor-ref
```

## Result (2026-12-09, torch 2.15.0+cpu)

| Target | argmax (64 rows) | max abs logit error | Binary |
|---|---|---|---|
| x86-64 native | matches torch | < 1e-5 | 5.6 MB |
| wasm32-wasip2 component, asyncify | matches torch | < 1e-5 | 2.08 MB, 708 KB gzip |

Both compiled natively: the build refuses the general-purpose runtime by
default and did not fall back. Not yet measured: speed, and a browser run
through jco.

Found along the way: `max(worst, abs(float_expr))` with `worst = 0.0` is
inferred as `int` ("expected int, got float"); `mlp.py` writes the
comparison without them.
