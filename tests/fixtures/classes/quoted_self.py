from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from typing_extensions import Self as ReturnType


class Frame:
    def __init__(self, value: int) -> None:
        self.value = value

    def increment(self) -> "ReturnType":
        self.value += 1
        return self


f = Frame(3)
print(f.increment() is f)
print(f.value)
