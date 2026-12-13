"""Train the M1 reference MLP (784-128-10) on MNIST with real torch.

Runs on CPython with torch and safetensors. Writes to OUTDIR:
  mnist.safetensors  the trained state_dict (0.weight, 0.bias, 2.weight, 2.bias)
  digits.u8          the first 1,000 test images, 784 bytes each
  labels.u8          their labels, one byte each
usage: python train.py RAWDIR OUTDIR   (RAWDIR holds the four MNIST idx files)
"""
import sys
from pathlib import Path

import torch
import torch.nn.functional as F
from safetensors.torch import save_file
from torch import nn


def idx(path: Path, header: int) -> torch.Tensor:
    return torch.frombuffer(bytearray(path.read_bytes()[header:]), dtype=torch.uint8)


raw, out = Path(sys.argv[1]), Path(sys.argv[2])
out.mkdir(parents=True, exist_ok=True)
torch.manual_seed(0)
torch.set_num_threads(2)
train_x = idx(raw / "train-images-idx3-ubyte", 16).reshape(-1, 784).float() / 255.0
train_y = idx(raw / "train-labels-idx1-ubyte", 8).long()
test_x = idx(raw / "t10k-images-idx3-ubyte", 16).reshape(-1, 784)
test_y = idx(raw / "t10k-labels-idx1-ubyte", 8)

model = nn.Sequential(nn.Linear(784, 128), nn.ReLU(), nn.Linear(128, 10))
opt = torch.optim.Adam(model.parameters(), lr=1e-3)
for epoch in range(3):
    order = torch.randperm(len(train_x))
    for i in range(0, len(order), 64):
        batch = order[i : i + 64]
        loss = F.cross_entropy(model(train_x[batch]), train_y[batch])
        opt.zero_grad()
        loss.backward()
        opt.step()
    model.eval()
    with torch.no_grad():
        acc = (model(test_x.float() / 255.0).argmax(dim=1) == test_y.long()).float().mean().item()
    model.train()
    print(f"epoch {epoch + 1}: loss {loss.item():.4f}, test accuracy {acc:.4f}")

save_file({k: v.contiguous() for k, v in model.state_dict().items()}, str(out / "mnist.safetensors"))
(out / "digits.u8").write_bytes(bytes(test_x[:1000].clone().untyped_storage()))
(out / "labels.u8").write_bytes(bytes(test_y[:1000].clone().untyped_storage()))
