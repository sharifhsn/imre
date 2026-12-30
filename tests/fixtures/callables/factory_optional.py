from typing import Callable


class Record:
    def __init__(self, x: int) -> None:
        self.x = x

    def value(self) -> int:
        return self.x


class Offset(Record):
    def value(self) -> int:
        return self.x + 3


def construct(num: int) -> Record:
    return Record(num * 2)


def choose(flag: bool, item: Record) -> Record | Callable[[int], Record]:
    if flag:
        return item
    return construct


def read(item: Callable[[int], Record] | Record) -> int:
    if isinstance(item, Record):
        return item.value()
    return item(4).value()


def maybe(item: Record | Callable[[int], Record] | None = None) -> int:
    if item is None:
        return -1
    if isinstance(item, Record):
        return item.value()
    return item(2).value()


def run() -> None:
    print(maybe(), maybe(None), maybe(construct))
    for flag in [True, False, True, False]:
        print(read(choose(flag, Record(1))))
        print(maybe(choose(flag, Offset(2))))


run()
