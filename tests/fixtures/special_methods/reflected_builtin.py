"""A builtin left operand falls back to the reflected method of the record."""


class Ratio:
    def __init__(self, top: int, bottom: int) -> None:
        self.top = top
        self.bottom = bottom

    def __repr__(self) -> str:
        return f"Ratio({self.top}, {self.bottom})"

    def __sub__(self, other: object) -> "Ratio":
        if isinstance(other, int):
            return Ratio(self.top - other * self.bottom, self.bottom)
        if isinstance(other, Ratio):
            return Ratio(
                self.top * other.bottom - other.top * self.bottom,
                self.bottom * other.bottom,
            )
        return NotImplemented

    def __rsub__(self, other: object) -> "Ratio":
        if isinstance(other, int):
            return Ratio(other * self.bottom - self.top, self.bottom)
        return NotImplemented

    def __rtruediv__(self, other: object) -> "Ratio":
        if isinstance(other, int):
            return Ratio(other * self.bottom, self.top)
        return NotImplemented

    def __rfloordiv__(self, other: int) -> int:
        return other * self.bottom // self.top

    def __rmod__(self, other: int) -> int:
        return other % self.bottom

    def __rpow__(self, other: int) -> int:
        return other * self.top + 1

    def __rlshift__(self, other: int) -> int:
        return other << self.top

    def __rand__(self, other: int) -> int:
        return other & self.top

    def __ror__(self, other: int) -> int:
        return other | self.top

    def __rxor__(self, other: int) -> int:
        return other ^ self.top

    def __isub__(self, other: int) -> "Ratio":
        self.top -= other * self.bottom
        return self


def main() -> None:
    ratio = Ratio(3, 4)
    print(f"{ratio - 1!r} {1 - ratio!r} {ratio - Ratio(1, 2)!r}")
    print(f"{2 / ratio!r}")
    print(7 // ratio, 7 % ratio, 2**ratio, 1 << ratio)
    print(6 & ratio, 4 | ratio, 5 ^ ratio)
    alias = ratio
    ratio -= 2
    print(f"{ratio!r} {alias is ratio}")
    try:
        print("x" - ratio)
    except TypeError as error:
        print(error)
    try:
        print(ratio - "x")
    except TypeError as error:
        print(error)


main()
