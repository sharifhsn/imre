# M1: MNIST inference written against torch

`infer.py` is an MNIST inference script written against torch's API. It runs
unchanged on CPython with real torch and, compiled by Imre, on Imre's torch
subset in `imre/` (`torch`, `torch.nn`, `torch.nn.functional`,
`safetensors.torch`), whose kernels are `_imre_tensor` in Imre's runtime.

```sh
# Reference, on CPython with torch and safetensors (any venv):
python wasm/mnist/train.py MNIST_RAW_DIR wasm/build/mnist   # trains, exports weights and 1,000 test digits
python wasm/mnist/infer.py wasm/build/mnist > wasm/build/mnist/expected.txt
# Imre, native:
target/release/imre build wasm/mnist/infer.py --extension-path wasm/mnist/imre -o /tmp/infer
/tmp/infer wasm/build/mnist | diff wasm/build/mnist/expected.txt -
```

`MNIST_RAW_DIR` holds the four uncompressed idx files from
`https://ossci-datasets.s3.amazonaws.com/mnist/`.

## Result (2026-12-10, torch 2.15.0+cpu)

| Run | Accuracy (1,000 test digits) | Predictions |
|---|---|---|
| CPython + torch | 974/1000 | reference |
| Imre, x86-64 native | 974/1000 | all 1,000 identical to torch |

The printed output, including softmax confidences to two places, is
byte-identical.

## Where the script departs from typical torch

Each departure is still valid torch, so the same file runs on both. Each is
waiting on an Imre frontend feature:

| Script uses | Instead of | Imre gap |
|---|---|---|
| `.div(255.0)`, `.eq(labels)` | `/ 255.0`, `== labels` | operator methods on native classes (on LLVM's line, not yet on trunk) |
| `nn.Sequential` | a `nn.Module` subclass with `self.fc1 = ...` | attribute-based submodule registration (`__setattr__`, `getattr`/`vars` by name) |
| `torch.set_grad_enabled(False)` | `with torch.no_grad():` | `with` on source-defined classes |
| `int(x.item())`, `[int(p) for p in t.tolist()]` | `x.item()`, `t.tolist()` | `int \| float` unions |
| `t.tolist()[:20]` | `t[:20].tolist()` | a `slice` parameter annotation |
| `bytes` buffers | `bytearray` | native `bytearray` |

Inside the subset: `nn.Sequential` is not a `Module` (Imre's heap types must
be acyclic), so it cannot be nested; `torch.dtype` is not exported (a
parameter named `dtype` cannot share a name with a class); `Tensor.float()`
lives on `Tensor` while its other methods live on `_TensorBase`, so the
method does not shadow the builtin `float` in their annotations.
