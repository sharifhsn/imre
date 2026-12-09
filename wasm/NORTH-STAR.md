# North star: a torch script in the browser

Sharif's goal: "a typical torch script compiled to wasm running purely in the
browser, using uv to grab dependencies, ruff to parse, ty to make the IR, Imre
to LLVM, then to wasm backend to translate."

This is a feasibility study, written before anything is built. Web facts were
checked on 2026-12-09; each has its source at the end. "Unknown" means no
source settled it.

## Recommendation

Use **the hybrid route**. Imre compiles the script and a pure-Python
`torch`-shaped package. The tensor work is done by Rust kernels in a new
runtime-provided module, `_imre_tensor`, linked into the same wasm module. Ship it as a **WASI 0.2 component** built with the
**Asyncify** fiber backend, and run it in the browser through `jco transpile`.

The first milestone is **inference only**: a PyTorch-trained MLP classifies
MNIST test digits in Chrome, Firefox and Safari. Its accuracy must match
PyTorch's on the same weights. Training (autograd) is the second milestone.

Why this route:
- torch has no wasm build at all. torch 2.15 publishes no wasm, Emscripten or
  Pyodide wheels, and Pyodide does not ship torch.
- Its C++ core is out of reach in any case: Imre refuses CPython C extensions,
  and on WASI its extension layer is compiled out.
- So the browser build cannot use torch's code. It can keep torch's API
  surface, and that is what a script author sees.

## (a) The typical torch script

Two variants of one script, kept small and typical:

- **Train:** an MLP (784 → 128 → ReLU → 10) on MNIST-sized data.
  - `nn.Module` subclass, `nn.Linear`, `nn.ReLU` or `F.relu`, and
    `nn.CrossEntropyLoss`.
  - `torch.optim.SGD` or `Adam`, and a `DataLoader` over a `TensorDataset`.
  - The loop: `loss.backward()`, `optimizer.step()`, `zero_grad()`.
  - Evaluation: `torch.no_grad()`, `argmax`, `.item()`.
  - `torch.save(model.state_dict())`.
- **Infer:** the same model.
  - `model.load_state_dict(torch.load(...))`, then `model.eval()`.
  - A forward pass under `torch.no_grad()`, then `softmax`/`argmax`.
- **CNN follow-on:** the classic MNIST CNN adds `nn.Conv2d`,
  `nn.MaxPool2d` (or `F.max_pool2d`), `nn.Dropout` and `torch.flatten`.

`torchvision.datasets.MNIST` downloads and unpacks files. That is the host's
job, not the script's: the browser build reads the data as bytes the page
provides.

## (b) What the script touches, and the three routes

What the inference script reaches in torch:
- `Tensor` with float32 storage, shape and strides.
- `matmul`/`addmm`, `relu`, `softmax`/`log_softmax` and `argmax`.
- Module registration: `__setattr__` and `parameters()`.
- `state_dict` loading and `no_grad`.

Training adds the autograd tape and its backward kernels, the loss, the
optimizer update and batching. The CNN adds `conv2d`, `max_pool2d` and
`dropout`.

All of it sits behind Python-level classes (`nn.Module`, `optim.Optimizer`),
which are ordinary Python Imre can compile. The math is under `torch._C`, which
is C++ (with CUDA), so Imre cannot compile it.

| Route | What Imre compiles | Where the math runs | Effort | Speed | Fit |
| --- | --- | --- | --- | --- | --- |
| **1. Typed pure-Python tensor subset** | the script and a small `torch`-like package written in typed Python (lists or `array` of floats) | Imre's own code, scalar loops | low: no new runtime code | lowest. Scalar loops, no SIMD128 unless LLVM vectorises them | a correctness reference and fallback, not the product |
| **2. Lower torch calls in the compiler** | the script. The compiler recognises `torch.*` calls and emits calls to a wasm tensor runtime | a Rust (or C) runtime | high: compiler work for every op and its typing | high | brittle. It ties the compiler to torch's API |
| **3. Hybrid (recommended)** | the script and a pure-Python `torch` package (`nn.Module`, optimizers) | Rust kernels in a runtime-provided module, `_imre_tensor` | medium | high: SIMD128 kernels, threads later | uses Imre's existing module and stub machinery |

How route 3 plugs in:
- Imre already builds native C extensions into static archives with `.pyi`
  stubs and links them into the application (`docs/extensions.md`).
- On WASI that C-API layer is compiled out (`crates/imre-runtime/src/lib.rs`).
- The way in on wasm is therefore a **runtime-provided module**, the way Imre
  ships its Rust standard-library modules, rather than the CPython C API.
- Checked: `crates/imre-ast/src/providers.rs` lists the modules the runtime
  provides in Rust, including private ones such as `_bz2` and `_zstd`.
- So the shape is two halves:
  - a pure-Python `torch` package (`nn.Module`, `optim`, `Tensor`'s Python
    surface) that Imre compiles from source;
  - a new private provider `_imre_tensor` holding the Rust kernels, typed by a
    `.pyi` beside Imre's other provider stubs.
- This needs no new extension point and no C API. ty checks the script against
  the package's annotations.

For the kernels, write a small Rust crate first: matmul, add, relu, softmax,
argmax and cross-entropy. Then measure against two existing libraries:
- **Burn's "Flex" CPU backend:** pure Rust, `no_std`-capable, and composes with
  Burn's Autodiff, so it can train.
- **Candle:** builds for wasm32 and supports training.

The inference-only runtimes are listed for comparison, but none of them can
train, and each brings its own model format and JS glue:
- tract;
- ONNX Runtime Web (14.8 MB SIMD-threaded wasm);
- ExecuTorch (`torch.export` → `.pte`);
- XNNPACK.

## (c) What the browser can run

Wasm features by browser (first version that ships each):

| Feature | Chrome | Firefox | Safari | Use here |
| --- | --- | --- | --- | --- |
| SIMD128 | 91 | 89 | 16.4 | kernels: yes |
| Relaxed SIMD | 114 | 145 | flag only | skip (Safari) |
| Threads (shared memory) | 74 | 79 | 14.1 | later, needs COOP/COEP headers on the page |
| Memory64 | 133 | 134 | Tech Preview only | not needed: MNIST fits in 4 GiB |
| JSPI | 137 | 153 | 27 | an option for blocking host calls |
| Stack switching (WasmFX) | flag only | no | no | **no**: use the Asyncify backend |
| Exceptions (exnref) | 137 | 131 | 18.4 | available |
| GC | 119 | 120 | 18.2 | not used |

Component model and WASI through jco:
- **jco 1.43.0** (2026-11-30) transpiles a component to core wasm plus JS.
  Its built-in worlds default to WASI 0.3.
- **WASI 0.2 in the browser** works today through preview2-shim:
  - console stdio;
  - `fetch` for HTTP;
  - an opt-in in-memory filesystem (`_setPreopens`).
  This is the shim set M1 uses.
- **WASI 0.3 in the browser** is partial. The preview3 shims have browser
  builds, but their `stream`/`future` host helpers are Node-only.
- **Cooperative threads:** jco's bindgen implements `thread.new-indirect`,
  yield and suspend with a JS scheduler. Whether that works in browsers is
  unknown. So the wasip3 cooperative-threads build (`wasm/coop`) is a later
  step, after a browser test.
- **Stack switching** exists only behind a Chrome flag, so the browser build
  uses the Asyncify fiber backend. Asyncify is about 1.25× the size of the
  stack-switching build and runs slower (`wasm/SIZE.md`).
- **WebGPU:** no wasm module reaches it without JS glue. Every project found
  goes through Emscripten's emdawnwebgpu or wasm-bindgen. Firefox on Linux has
  WebGPU only in Nightly. GPU kernels are out of scope until a CPU path works.

What must be shimmed:
- the data file (an in-memory preopen or bytes passed in);
- stdout to the page.
Nothing else in the M1 script needs a host.

## (d) Where uv fits

- **Lock and resolve.** `uv lock` the script's project as usual, with torch
  pinned. The host side (training the reference weights, checking accuracy)
  runs on CPython with real torch.
- **The wasm build never installs torch.** There is no wasm wheel. `torch`
  resolves to Imre's provided module instead. uv's `--python-platform` knows
  Pyodide/Emscripten tags (`wasm32-pyodide2025`, `wasm32-pyemscripten_2026_0`),
  but those are Emscripten, not WASI. Imre would need its own wasm32 platform
  tag (its native tags look like `imre314-imre1-linux_x86_64`) before uv can
  resolve wasm wheels for it.
- **Stubs.** torch ships inline types (`py.typed`). The `.pyi` for Imre's
  `torch` subset should be checked against torch's own signatures, so ty sees
  the same types on the host and in the wasm build.
- **Pure-Python dependencies** (none in the M1 script) resolve through uv and
  compile from source, as Imre already does natively (`uv run --python imre`).

## Milestones

**M1: inference, end to end in a browser.**
1. On the host, train the 784-128-10 MLP with real torch, under uv. Export the
   weights as raw float32 or safetensors.
2. Write `infer.py` against torch's API. It loads the weights, runs 1,000 test
   digits, and prints accuracy plus the first predictions.
3. Imre compiles `infer.py` for wasm32-wasip2 with Asyncify. `torch` is the
   subset package over `_imre_tensor`: `Tensor`, `nn.Module`, `nn.Linear`,
   `nn.ReLU`, `nn.Sequential`, `no_grad`, `argmax`, `softmax`,
   `load_state_dict`, and `load` for the weights format.
4. Transpile with jco. A static page provides the weights and digits through
   the in-memory filesystem and prints stdout.
5. **Done when:** accuracy and predictions match CPython + torch exactly
   (argmax) in Chrome, Firefox and Safari. Report the transfer size and the
   time to first result.

**M2: training.** Add the autograd tape, `CrossEntropyLoss`, `SGD`/`Adam` and
batching. Train a few epochs in the browser, with the loss curve within
tolerance of torch's.

**M3: the CNN**, then threads (wasip3 cooperative threads once jco runs them in
a browser, or wasi-threads-style parallel kernels behind COOP/COEP), then
SIMD-tuned kernels.

### Rough sizes for M1 (estimates, to be measured)

| Part | Size | Basis |
| --- | --- | --- |
| Imre program + runtime (Asyncify, brotli) | 1.1–1.4 MiB | `wasm/SIZE.md`: hello 1.1 MiB, records 1.4 MiB |
| Kernel crate (MLP ops, SIMD128) | 50–200 KB | estimate |
| jco glue + preview2-shim | a few hundred KB | estimate; measure |
| Weights, 101,770 float32 | 398 KiB | 784·128 + 128 + 128·10 + 10 parameters |
| 1,000 test digits | 766 KiB | 1,000 × 784 bytes |
| **Total** | **about 2.5–3 MiB** | |
| For comparison | ONNX Runtime Web: 14.8 MB wasm alone. Pyodide: 9.6 MB core + numpy 2.96 MB compressed, and no torch | |

## Risks

- **The `_imre_tensor` provider.** Providers follow an existing pattern
  (`_bz2`, `_zstd`). Not yet tried: a provider whose objects are a new native
  type (a tensor handle) crossing into compiled Python. Prototype that first;
  it decides the route's cost.
- **API breadth.** "Typical" torch scripts drift quickly: broadcasting,
  in-place ops, dtype promotion, `view`/`reshape` semantics. Keep the subset
  explicit, and have Imre's compile-time diagnostics name the missing
  attribute, as they do for WASI today.
- **Autograd (M2)** is the largest single piece. Burn's Autodiff can stand in
  for it, at the cost of a dependency and size.
- **jco in browsers.** The P2 shims are mature. Browser P3 async and
  cooperative threads are unproven, so M1 stays on P2.
- **Safari** lacks relaxed SIMD, memory64 and stack switching. The plan avoids
  all three.
- **Float results.** Argmax matches are a fair bar for M1. Bit-exact logits
  across SIMD kernels and torch's CPU kernels are not.
- **Performance.** Asyncify costs speed and size. JSPI or browser stack
  switching would remove that later.

## Sources (checked 2026-12-09)

- Wasm features by browser: github.com/WebAssembly/website `features.json` (2026-11-30)
- jco 1.43.0: github.com/bytecodealliance/jco/releases/tag/jco-v1.43.0. Shims:
  jco `docs/src/wasi/preview2-shim.md` and `preview3-shim.md`. Threads:
  `crates/js-component-bindgen/src/intrinsics/p3/async_task.rs`, PR #2539
- torch wheels: pypi.org/pypi/torch/json (2.15.0, 2026-10-28). Inline types:
  pytorch `torch/py.typed`
- Pyodide 314.0.8 lockfile: cdn.jsdelivr.net/pyodide/v314.0.8/full/pyodide-lock.json
- uv platforms: astral-sh/uv `crates/uv-configuration/src/target_triple.rs`
- Burn: github.com/tracel-ai/burn. Candle: github.com/huggingface/candle.
  tract: github.com/sonos/tract. ONNX Runtime Web sizes:
  data.jsdelivr.com/v1/packages/npm/onnxruntime-web@1.31.1. ExecuTorch
  WebGPU: docs.pytorch.org/executorch/stable/backends/webgpu/webgpu-overview.html
- WebGPU status: github.com/gpuweb/gpuweb/wiki/Implementation-Status (2026-10-02)
- Local: `wasm/SIZE.md`, `docs/extensions.md`, `wasm/SHARED-EVERYTHING.md`,
  research/imre-component-model-20261208/NOTE.md
