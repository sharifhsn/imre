from typing import TypeVar

T = TypeVar("T")


class Product:
    def __init__(self) -> None:
        self.price = 8


class Factory:
    def select(self, cls: type[T], enabled: bool) -> T | None:
        if enabled:
            return cls()
        return None

    def first(self, values: list[T]) -> T:
        return values[0]


def run() -> None:
    factory = Factory()
    item = factory.select(Product, True)
    if item is not None:
        print(item.price)
    print(factory.select(Product, False) is None)
    print(factory.first(["ready", "later"]))


run()
