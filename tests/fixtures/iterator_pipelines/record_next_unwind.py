import weakref


class Sequence:
    def __init__(self, stop: int):
        self.limit = stop
        self.at = 0

    def __iter__(self) -> "Sequence":
        print("iter", self.at)
        return self

    def __next__(self) -> int:
        print("pull", self.at)
        if self.at >= self.limit:
            raise StopIteration("done")
        self.at += 1
        return self.at


class Source:
    def __init__(self, n: int):
        self.count = n

    def __iter__(self) -> Sequence:
        print("acquire", self.count)
        return Sequence(self.count)


class Observer:
    def __init__(self, item: Sequence):
        self.link: Sequence = weakref.proxy(item)


def produce(roots: list[Observer]) -> Sequence:
    src = Sequence(2)
    roots.append(Observer(src))
    return src


def check(item: Observer) -> None:
    try:
        print("retained", item.link.at)
    except ReferenceError:
        print("released")


watches: list[Observer] = []
try:
    for n in produce(watches):
        check(watches[0])
        raise ValueError("test")
except ValueError:
    print("handled")
check(watches[0])
