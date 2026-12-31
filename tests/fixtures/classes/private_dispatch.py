from typing import Callable


def apply(callback: Callable[[int], int], value: int) -> int:
    return callback(value)


class _Base:
    def __init__(self, count: int) -> None:
        self.count = count

    def __change(self, amount: int) -> int:
        self.count += amount
        return self.count

    def update(self, amount: int) -> int:
        return apply(self.__change, amount)


class Child(_Base):
    def __change(self, amount: int) -> int:
        self.count -= amount
        return self.count

    def reduce(self, amount: int) -> int:
        return self.__change(amount)


def via_base(item: _Base) -> int:
    return item._Base__change(3)


child = Child(10)
print(child.update(4), child.reduce(1), via_base(child))
print(child._Child__change(2), child._Base__change(5), child.count)
