"""safetensors.torch.load_file for Imre's torch subset (F32, one or two dimensions).

The format: an 8-byte little-endian header length, a JSON header naming each
tensor's dtype, shape and byte offsets, then the raw data.
"""
import _imre_tensor as _T

from torch import Tensor, float32


class _Header:
    """Just enough JSON for a safetensors header, read as ASCII bytes."""

    data: bytes
    at: int
    end: int

    def __init__(self, data: bytes, start: int, end: int) -> None:
        self.data = data
        self.at = start
        self.end = end

    def skip(self) -> None:
        while self.at < self.end and self.data[self.at] in (32, 9, 10, 13):
            self.at += 1

    def peek(self) -> int:
        self.skip()
        if self.at >= self.end:
            raise ValueError("safetensors header: unexpected end")
        return self.data[self.at]

    def expect(self, ch: str) -> None:
        if self.peek() != ord(ch):
            raise ValueError(f"safetensors header: expected {ch!r} at {self.at}")
        self.at += 1

    def string(self) -> str:
        self.expect('"')
        value = ""
        while self.data[self.at] != 34:
            value += chr(self.data[self.at])
            self.at += 1
        self.at += 1
        return value

    def ints(self) -> list[int]:
        self.expect("[")
        out: list[int] = []
        while self.peek() != 93:
            n = 0
            while 48 <= self.data[self.at] <= 57:
                n = n * 10 + self.data[self.at] - 48
                self.at += 1
            out.append(n)
            if self.peek() == 44:
                self.at += 1
        self.at += 1
        return out

    def skip_object(self) -> None:
        depth = 0
        while True:
            ch = self.data[self.at]
            self.at += 1
            if ch == 34:
                while self.data[self.at] != 34:
                    self.at += 1
                self.at += 1
            elif ch == 123:
                depth += 1
            elif ch == 125:
                depth -= 1
                if depth == 0:
                    return


def load_file(filename: str) -> dict[str, Tensor]:
    with open(filename, "rb") as f:
        raw = f.read()
    length = 0
    for i in range(8):
        length |= raw[i] << (8 * i)
    header = _Header(raw, 8, 8 + length)
    base = 8 + length
    tensors: dict[str, Tensor] = {}
    header.expect("{")
    while header.peek() != 125:
        name = header.string()
        header.expect(":")
        if name == "__metadata__":
            header.skip()
            header.skip_object()
        else:
            dtype = ""
            shape: list[int] = []
            offsets: list[int] = []
            header.expect("{")
            while header.peek() != 125:
                key = header.string()
                header.expect(":")
                if key == "dtype":
                    dtype = header.string()
                elif key == "shape":
                    shape = header.ints()
                elif key == "data_offsets":
                    offsets = header.ints()
                else:
                    raise ValueError(f"safetensors header: unknown field {key!r}")
                if header.peek() == 44:
                    header.at += 1
            header.at += 1
            if dtype != "F32" or len(offsets) != 2 or len(shape) not in (1, 2):
                raise NotImplementedError(f"{name}: only F32 tensors of one or two dimensions are supported")
            data = raw[base + offsets[0] : base + offsets[1]]
            if len(shape) == 1:
                tensors[name] = Tensor(_T.from_bytes(data, 1, shape[0]), 1, float32)
            else:
                tensors[name] = Tensor(_T.from_bytes(data, shape[0], shape[1]), 2, float32)
        if header.peek() == 44:
            header.at += 1
    return tensors
