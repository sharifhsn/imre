"""Reference for the _imre_tensor prototype: run a 784-128-10 MLP in torch.

Writes float32 little-endian files to OUTDIR: x (64x784), w1 (784x128),
b1 (1x128), w2 (128x10), b2 (1x10) and logits (64x10, torch's output).
usage: python make_ref.py OUTDIR   (with torch installed)
"""
import sys
from pathlib import Path

import torch

out = Path(sys.argv[1])
out.mkdir(parents=True, exist_ok=True)
torch.manual_seed(0)
model = torch.nn.Sequential(torch.nn.Linear(784, 128), torch.nn.ReLU(), torch.nn.Linear(128, 10))
x = torch.rand(64, 784)
with torch.no_grad():
    logits = model(x)
tensors = {
    "x": x,
    # nn.Linear stores (out, in); the prototype multiplies x @ w, so (in, out).
    "w1": model[0].weight.T.contiguous(),
    "b1": model[0].bias.reshape(1, -1),
    "w2": model[2].weight.T.contiguous(),
    "b2": model[2].bias.reshape(1, -1),
    "logits": logits,
}
for name, t in tensors.items():
    # A fresh contiguous copy owns exactly these values; x86/ARM are little-endian.
    (out / f"{name}.f32").write_bytes(bytes(t.to(torch.float32).clone().contiguous().untyped_storage()))
print("argmax", logits.argmax(dim=1).tolist())
