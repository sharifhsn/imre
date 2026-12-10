"""Imre's torch subset for M1: float32 CPU tensors of one or two dimensions.

Values live in `_imre_tensor` handles (Rust kernels in Imre's runtime). A
one-dimensional tensor of n values is stored as a 1 x n handle. dtypes are
tracked here; every value is held as float32, which is exact for the uint8
and small int64 values M1 uses.
"""

import _imre_tensor as _T


class _DType:
    name: str
    is_floating_point: bool

    def __init__(self, name: str, is_floating_point: bool) -> None:
        self.name = name
        self.is_floating_point = is_floating_point

    def __repr__(self) -> str:
        return "torch." + self.name


uint8 = _DType("uint8", False)
int64 = _DType("int64", False)
long = int64
float32 = _DType("float32", True)
bool_ = _DType("bool", False)


class _TensorBase:
    """Everything but float(): a float() method in Tensor's own body would
    shadow the builtin in these annotations."""

    _data: _T.Tensor
    ndim: int
    dtype: _DType

    def __init__(self, data: _T.Tensor, ndim: int, dtype: _DType) -> None:
        self._data = data
        self.ndim = ndim
        self.dtype = dtype

    def size(self, dim: int) -> int:
        if self.ndim == 1:
            if dim not in (0, -1):
                raise IndexError("Dimension out of range")
            return _T.cols(self._data)
        if dim in (0, -2):
            return _T.rows(self._data)
        if dim in (1, -1):
            return _T.cols(self._data)
        raise IndexError("Dimension out of range")

    def reshape(self, rows: int, cols: int) -> "Tensor":
        return Tensor(_T.reshape(self._data, rows, cols), 2, self.dtype)

    def long(self) -> "Tensor":
        return Tensor(self._data, self.ndim, int64)

    def div(self, other: float) -> "Tensor":
        return Tensor(_T.div_scalar(self._data, other), self.ndim, float32)

    def eq(self, other: "Tensor") -> "Tensor":
        return Tensor(_T.eq(self._data, other._data), self.ndim, bool_)

    def argmax(self, dim: int) -> "Tensor":
        _check_rows(self, dim)
        return Tensor(_T.argmax_rows(self._data), 1, int64)

    def max(self, dim: int) -> "MaxResult":
        _check_rows(self, dim)
        return MaxResult(
            Tensor(_T.max_rows(self._data), 1, self.dtype),
            Tensor(_T.argmax_rows(self._data), 1, int64),
        )

    def sum(self) -> "Tensor":
        total = _T.zeros(1, 1)
        _T.set(total, 0, 0, _T.sum(self._data))
        result = int64 if not self.dtype.is_floating_point else float32
        return Tensor(total, 0, result)

    # torch returns int for integer dtypes. Imre's unions cannot express
    # int | float yet, so these return float; callers convert with int().
    def item(self) -> float:
        if _T.rows(self._data) * _T.cols(self._data) != 1:
            raise RuntimeError("a Tensor with more than one element cannot be converted to Scalar")
        return _T.get(self._data, 0, 0)

    def tolist(self) -> list[float]:
        if self.ndim != 1:
            raise NotImplementedError("tolist supports one-dimensional tensors")
        return [_T.get(self._data, 0, c) for c in range(_T.cols(self._data))]




class Tensor(_TensorBase):
    def float(self) -> "Tensor":
        return Tensor(self._data, self.ndim, float32)

class MaxResult:
    values: Tensor
    indices: Tensor

    def __init__(self, values: Tensor, indices: Tensor) -> None:
        self.values = values
        self.indices = indices


def _check_rows(t: _TensorBase, dim: int) -> None:
    if t.ndim != 2 or dim not in (1, -1):
        raise NotImplementedError("reductions support dim=1 of a two-dimensional tensor")


def frombuffer(buffer: bytes, dtype: _DType) -> Tensor:
    if dtype is not uint8:
        raise NotImplementedError("frombuffer supports dtype=torch.uint8")
    return Tensor(_T.from_u8(buffer, 1, len(buffer)), 1, uint8)


_grad_enabled = [True]


def set_grad_enabled(mode: bool) -> None:
    """Gradients are never tracked in this subset; the flag is kept for is_grad_enabled."""
    _grad_enabled[0] = mode


def is_grad_enabled() -> bool:
    return _grad_enabled[0]


class no_grad:
    """Ready for `with torch.no_grad():`, which Imre's with statement does not
    accept for source-defined classes yet; use set_grad_enabled(False) today."""

    def __enter__(self) -> None:
        set_grad_enabled(False)

    def __exit__(self, *args: object) -> None:
        set_grad_enabled(True)
