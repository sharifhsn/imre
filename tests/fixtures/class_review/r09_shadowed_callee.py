# The callee is the parameter `make`, not the module-level function of that name;
# the field takes the module-level function's `int` and the store is then refused.
from typing import Callable


def make() -> int:
    return 1


def numbers() -> list[int]:
    return [4, 5]


class Holder:
    def __init__(self, make: Callable[[], list[int]]) -> None:
        self.x = make()


print(Holder(numbers).x)
