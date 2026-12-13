"""The _imre_tensor prototype: a 784-128-10 MLP forward pass in compiled Python.

Reads torch's weights and inputs (wasm/tensor/make_ref.py) as float32 bytes,
computes relu(x @ w1 + b1) @ w2 + b2 with _imre_tensor, and compares the
argmax and logits with torch's own output.
usage: mlp.py DATADIR
"""
import sys

import _imre_tensor as T


def load(path: str, rows: int, cols: int) -> T.Tensor:
    with open(path, "rb") as f:
        return T.from_bytes(f.read(), rows, cols)


def forward(x: T.Tensor, w1: T.Tensor, b1: T.Tensor, w2: T.Tensor, b2: T.Tensor) -> T.Tensor:
    hidden = T.relu(T.add(T.matmul(x, w1), b1))
    return T.add(T.matmul(hidden, w2), b2)


def main() -> None:
    d = sys.argv[1]
    x = load(d + "/x.f32", 64, 784)
    logits = forward(
        x,
        load(d + "/w1.f32", 784, 128),
        load(d + "/b1.f32", 1, 128),
        load(d + "/w2.f32", 128, 10),
        load(d + "/b2.f32", 1, 10),
    )
    expected = load(d + "/logits.f32", 64, 10)
    picks: list[int] = []
    worst = 0.0
    agree = True
    for r in range(T.rows(logits)):
        picks.append(T.argmax_row(logits, r))
        agree = agree and T.argmax_row(logits, r) == T.argmax_row(expected, r)
        for c in range(T.cols(logits)):
            gap = T.get(logits, r, c) - T.get(expected, r, c)
            if gap < 0.0:
                gap = -gap
            if gap > worst:
                worst = gap
    print("argmax", picks)
    print("argmax matches torch:", agree)
    print("max |logit - torch| < 1e-5:", worst < 1e-5)


main()
