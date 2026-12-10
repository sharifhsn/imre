"""`__str__ = __repr__` in a class body: the representation is the text as well.

A subclass that defines `__repr__` again keeps the inherited `__str__`.
"""


class Timeout:
    def __init__(self, total: float) -> None:
        self.total = total

    def __repr__(self) -> str:
        return f"Timeout(total={self.total!r})"

    __str__ = __repr__


class Strict(Timeout):
    def __repr__(self) -> str:
        return f"Strict({self.total!r})"


def show(timeout: Timeout) -> None:
    print(str(timeout), repr(timeout))
    print(f"{timeout} {timeout!r}")


show(Timeout(1.5))
show(Strict(2.0))
