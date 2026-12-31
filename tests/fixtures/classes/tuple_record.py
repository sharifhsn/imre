from __future__ import annotations


class Intervals:
    __slots__ = ("size",)

    def __init__(self, size: int) -> None:
        self.size = size

    def __len__(self) -> int:
        print("len", self.size)
        return self.size


class Marker:
    def __bool__(self) -> bool:
        print("bool")
        return False


def direct(value: tuple[int] | Intervals) -> None:
    print(isinstance(value, Intervals), isinstance(value, tuple), bool(value))
    if isinstance(value, tuple):
        print(value[0])
    else:
        print(value.size)


def inspect(value: Intervals | tuple[int, ...] | None) -> None:
    if value is None:
        print("none")
        return
    print(isinstance(value, tuple), isinstance(value, Intervals), not value)
    if isinstance(value, Intervals):
        print(value.size)
    else:
        print(len(value))


def check(value: Marker | tuple[int, ...]) -> None:
    if value:
        print("live")
    else:
        print("false")


def run() -> None:
    empty = Intervals(0)
    single = Intervals(1)
    direct((17,))
    direct(empty)
    direct(single)
    inspect(None)
    inspect(single)
    inspect(empty)
    values: tuple[int, ...] = ()
    inspect(values)
    check(values)
    values = (1, 2)
    inspect(values)
    check(values)
    check(Marker())


run()
