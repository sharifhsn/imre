class History:
    def __init__(self, values: list[int]) -> None:
        self.keys = set()
        self.value = 0
        for n in values:
            self.value ^= n
        self.keys.clear()
        self.keys.add(self.value)

    def record(self, n: int) -> bool:
        old = n in self.keys
        self.keys.add(n)
        return old


class Names:
    def __init__(self) -> None:
        self.items = []
        self.first = "red"
        self.items.append(self.first)


def check() -> None:
    a = History([3, 6])
    b = History([])
    print(a.record(5), a.record(9), a.record(9), b.record(5))
    print(a.value, b.value, len(a.keys), len(b.keys))
    x = Names()
    x.items.append("blue")
    print(x.items, Names().items)


check()
