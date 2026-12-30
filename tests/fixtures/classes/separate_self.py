from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from typing_extensions import Self as Result


class Self:
    def __init__(self, n: int) -> None:
        self.n = n


class Frame:
    def __init__(self, value: int) -> None:
        self.value = value

    def other(self) -> Self:
        return Self(self.value + 1)

    def same(self) -> Result:
        return self


frame = Frame(7)
print(frame.other().n, frame.same() is frame)
