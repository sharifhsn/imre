"""A float bound admits integers without sacrificing their Python identity."""

from typing import Generic, TypeVar


Number = TypeVar("Number", bound=float, covariant=True)


class Limit(Generic[Number]):
    minimum: Number | None

    def __init__(self, minimum: Number | None = None) -> None:
        self.minimum = minimum

    def report(self) -> None:
        x = self.minimum
        if x is None:
            print("none")
            return
        if isinstance(x, int):
            print("integer", x, bool(x))
        else:
            print("float", x, bool(x))


Limit().report()
Limit(0).report()
Limit(9007199254740993).report()
Limit(1 << 100).report()
Limit(0.0).report()
Limit(-7.5).report()
