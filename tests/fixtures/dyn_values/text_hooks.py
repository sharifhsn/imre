from typing import Any


class Shown:
    def __init__(self, n: int) -> None:
        self.n = n

    def __repr__(self) -> str:
        return "Shown(" + str(self.n) + ")"


class Named(Shown):
    def __init__(self, n: int) -> None:
        super().__init__(n)
        self.tag = "t"

    def __str__(self) -> str:
        return "named " + self.tag


class Last(Named):
    pass


def hold(value: object) -> object:
    return value


def text(value: Any) -> str:
    return str(value)


values: list[object] = [Shown(1), Named(2), Last(3)]
for value in values:
    print(value)
    print(str(value), repr(value))
    print(f"{value} {value!r}")
    print(text(value))
print(values)
print(hold(Shown(4)), hold(Named(5)), hold(Last(6)))
