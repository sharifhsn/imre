"""nn for Imre's torch subset: Module, Linear, ReLU and Sequential."""
import _imre_tensor as _T

from torch import Tensor, float32
from torch.nn import functional as F


class Module:
    training: bool

    def __init__(self) -> None:
        self.training = True

    def forward(self, x: Tensor) -> Tensor:
        raise NotImplementedError

    def __call__(self, x: Tensor) -> Tensor:
        return self.forward(x)

    def eval(self) -> "Module":
        self.training = False
        return self

    def _load(self, prefix: str, state: dict[str, Tensor]) -> int:
        """Take this module's entries from state; return how many it used."""
        return 0

    def load_state_dict(self, state_dict: dict[str, Tensor]) -> None:
        used = self._load("", state_dict)
        if used != len(state_dict):
            raise RuntimeError("Error(s) in loading state_dict: unexpected keys")


def _take(state: dict[str, Tensor], key: str, rows: int, cols: int) -> Tensor:
    if key not in state:
        raise RuntimeError(f'Error(s) in loading state_dict: missing key "{key}"')
    t = state[key]
    if t.ndim == 1:
        ok = rows == 1 and t.size(0) == cols
    else:
        ok = t.size(0) == rows and t.size(1) == cols
    if not ok:
        raise RuntimeError(f'Error(s) in loading state_dict: size mismatch for "{key}"')
    return t


class Linear(Module):
    in_features: int
    out_features: int
    weight: Tensor
    bias: Tensor

    def __init__(self, in_features: int, out_features: int) -> None:
        super().__init__()
        self.in_features = in_features
        self.out_features = out_features
        # torch initializes randomly; M1 always loads trained weights.
        self.weight = Tensor(_T.zeros(out_features, in_features), 2, float32)
        self.bias = Tensor(_T.zeros(1, out_features), 1, float32)

    def forward(self, x: Tensor) -> Tensor:
        return F.linear(x, self.weight, self.bias)

    def _load(self, prefix: str, state: dict[str, Tensor]) -> int:
        self.weight = _take(state, prefix + "weight", self.out_features, self.in_features)
        self.bias = _take(state, prefix + "bias", 1, self.out_features)
        return 2


class ReLU(Module):
    def forward(self, x: Tensor) -> Tensor:
        return F.relu(x)


class Sequential:
    """A Module in torch. Here it stands alone: Imre's heap types must be
    acyclic, and a Module holding Modules would be a cycle. So a Sequential
    holds layers but cannot itself be a layer of another Sequential."""

    training: bool
    layers: list[Module]

    def __init__(self, *modules: Module) -> None:
        self.training = True
        self.layers = [m for m in modules]

    def forward(self, x: Tensor) -> Tensor:
        for layer in self.layers:
            x = layer(x)
        return x

    def __call__(self, x: Tensor) -> Tensor:
        return self.forward(x)

    def eval(self) -> "Sequential":
        self.training = False
        for layer in self.layers:
            layer.eval()
        return self

    def load_state_dict(self, state_dict: dict[str, Tensor]) -> None:
        used = 0
        for i, layer in enumerate(self.layers):
            used += layer._load(str(i) + ".", state_dict)
        if used != len(state_dict):
            raise RuntimeError("Error(s) in loading state_dict: unexpected keys")
