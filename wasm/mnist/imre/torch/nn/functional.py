"""torch.nn.functional for Imre's torch subset."""
import _imre_tensor as _T

from torch import Tensor, float32


def linear(x: Tensor, weight: Tensor, bias: Tensor) -> Tensor:
    return Tensor(_T.linear(x._data, weight._data, bias._data), 2, float32)


def relu(x: Tensor) -> Tensor:
    return Tensor(_T.relu(x._data), x.ndim, x.dtype)


def softmax(x: Tensor, dim: int) -> Tensor:
    if x.ndim != 2 or dim not in (1, -1):
        raise NotImplementedError("softmax supports dim=1 of a two-dimensional tensor")
    return Tensor(_T.softmax_rows(x._data), 2, float32)
