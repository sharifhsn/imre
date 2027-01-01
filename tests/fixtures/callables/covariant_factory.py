from typing import Callable


class Base:
    def __init__(self, n: int) -> None:
        self.n = n

    def value(self) -> int:
        return self.n


class Child(Base):
    def value(self) -> int:
        return self.n + 100


class Alternate(Base):
    def value(self) -> int:
        return self.n - 100


def selected(flag: bool) -> None:
    factory = Child if flag else Alternate
    print(factory(n=7).value(), factory is Child, factory is Alternate)


def ordinary(n: int) -> Base:
    return Base(n + 1)


def child(n: int) -> Child:
    return Child(n + 3)


def check(factory: Callable[[int], Base]) -> int:
    return factory(1).value()


def either(factory: str | Callable[[int], Base]) -> int:
    if isinstance(factory, str):
        return len(factory)
    return factory(2).value()


def combine(builder: Callable[[int], Child]) -> None:
    print(check(ordinary), check(builder))
    print(either("abc"), either(builder), either(ordinary))


combine(child)
combine(Child)
selected(False)
selected(True)
