"""Narrow immediately after a populated store on every normal edge."""


def produce(n: int) -> tuple[int, int] | tuple[int, int, int]:
    print("compute", n)
    if n:
        return (n, n + 1, 0)
    return (0, 1)


class Sample:
    def __init__(self, n: int, label: str | None = None):
        self.n = n
        self._key: tuple[int, int] | tuple[int, int, int] | None = None
        self.label = label

    @property
    def key(self) -> tuple[int, int] | tuple[int, int, int]:
        if self._key is None:
            self._key = produce(self.n)
        return self._key

    def name(self) -> str:
        if self.label is None:
            self.label = "untitled"
        return self.label

    def change(self, b: bool) -> str:
        if b:
            self.label = ""
        else:
            self.label = "other"
        return self.label

    def reset(self, label: str) -> str:
        self.label = label
        return self.label


def check(n: int) -> None:
    item = Sample(n)
    print(item.key == item.key, item.name())
    print(item.change(True), item.name(), item.change(False), item.reset("last"))


check(0)
check(3)
