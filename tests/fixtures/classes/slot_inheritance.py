"""An empty slot extension preserves its parent layout without copying descriptors."""


class Base(object):
    __slots__ = ("enabled",)

    def __init__(self, enabled: bool) -> None:
        self.enabled: bool = enabled

    def read(self) -> bool:
        return self.enabled


class Named(Base):
    __slots__ = ("label", "count")

    def __init__(self, label: str, enabled: bool, count: int) -> None:
        super().__init__(enabled)
        self.label: str = label
        self.count: int = count

    def report(self) -> None:
        print(self.label, self.count, self.enabled)


class Fixed(Named):
    __slots__ = ()


class More(Fixed):
    __slots__ = ("suffix",)

    def __init__(self, name: str, n: int, suffix: bytes) -> None:
        super().__init__(name, False, n)
        self.suffix: bytes = suffix


def toggle(item: Base) -> None:
    item.enabled = not item.read()


def run() -> None:
    first = Fixed("fixed", False, 5)
    first.report()
    toggle(first)
    first.report()
    second = More("more", 2 ** 70, b"!")
    second.report()
    print(second.suffix)
    toggle(second)
    second.label = "updated"
    second.report()
    print(Base.__slots__, Named.__slots__, Fixed.__slots__, More.__slots__)


run()
