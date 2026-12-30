"""The lexical owner of an explicit super call survives derived receivers."""


def record(n: int) -> int:
    print("record", n)
    return n


class Root:
    value: int

    def __init__(self, value: int) -> None:
        self.value = record(value)


class Middle(Root):
    original: str

    def __init__(self, value: int, label: str) -> None:
        saved: str = label + "!"
        count: int = record(value + 1)
        super(Middle, self).__init__(value=record(count + 1))
        self.original = saved


class Leaf(Middle):
    total: int

    def __init__(self, n: int) -> None:
        n2: int = n * 2
        super(Leaf, self).__init__(n2, "leaf")
        after: int = self.value + n
        self.total = after


def run() -> None:
    first = Middle(1, "direct")
    print(first.original, first.value)
    second = Leaf(2 ** 75)
    print(second.original, second.value, second.total)


run()
