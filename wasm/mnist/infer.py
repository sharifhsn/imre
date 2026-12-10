"""M1: MNIST inference written against torch's API.

The same file runs on CPython with real torch and, compiled by Imre, on
Imre's torch subset (wasm/mnist/imre/), natively or as WebAssembly.
It uses torch's method forms (.div, .eq) rather than operators: Imre's native
classes do not support operator methods yet. int() around item() and
tolist() values: Imre cannot yet type their int | float result. set_grad_enabled(False) in
place of `with torch.no_grad():`, which Imre's with statement does not accept
for source-defined classes yet.
usage: infer.py DATADIR   (mnist.safetensors, digits.u8, labels.u8 from train.py)
"""
import sys

import torch
import torch.nn.functional as F
from safetensors.torch import load_file
from torch import nn


def read(path: str) -> bytes:
    with open(path, "rb") as f:
        return f.read()


def main() -> None:
    data = sys.argv[1]
    model = nn.Sequential(nn.Linear(784, 128), nn.ReLU(), nn.Linear(128, 10))
    model.load_state_dict(load_file(data + "/mnist.safetensors"))
    model.eval()
    images = torch.frombuffer(read(data + "/digits.u8"), dtype=torch.uint8)
    labels = torch.frombuffer(read(data + "/labels.u8"), dtype=torch.uint8)
    x = images.reshape(1000, 784).float().div(255.0)
    torch.set_grad_enabled(False)
    logits = model(x)
    probs = F.softmax(logits, dim=1)
    pred = logits.argmax(dim=1)
    correct = int(pred.eq(labels.long()).sum().item())
    print(f"accuracy: {correct}/1000")
    print("first predictions:", [int(p) for p in pred.tolist()[:20]])
    print("first labels:     ", [int(n) for n in labels.tolist()[:20]])
    top = probs.max(dim=1).values
    print("confidence:", [f"{p:.2f}" for p in top.tolist()[:10]])


main()
