from typing import Callable


class Holder:
    fn: Callable[[int], int] | None

    def __init__(self) -> None:
        self.fn = None


try:
    print(Holder().fn(1))
except TypeError as err:
    print(str(err))
