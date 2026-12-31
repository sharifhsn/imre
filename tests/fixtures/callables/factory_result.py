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

    def build(num: int) -> Record:
        return Record(num + item.value())

    return build


def read(item: Callable[[int], Record] | Record) -> int:
    if isinstance(item, Record):
        return item.value()
    return item(4).value()


def run() -> None:
    row = Offset(4)
    saved = choose(False, row)
    print(read(saved))
    row.x = 11
    print(read(saved))
    for flag in [True, False, True, False]:
        print(read(choose(flag, Record(1))))
        print(read(choose(flag, Offset(2))))


run()
