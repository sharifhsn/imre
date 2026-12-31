"""A static factory must receive only its arguments during construction."""

from typing import override


class Factory:
    result: int

    def __init__(self, initial: int, use: bool) -> None:
        extra = initial + 1
        if use:
            outcome = self.build(initial, extra)
        else:
            outcome = 0
        self.result = outcome

    @staticmethod
    def build(a: int, b: int) -> int:
        print("base", a, b)
        return a + b


class Child(Factory):
    @override
    @staticmethod
    def build(a: int, b: int) -> int:
        print("child", a, b)
        if a < 0:
            raise ValueError("negative")
        return a * b


class Holder:
    result: int

    def __init__(self, initial: int) -> None:
        self.result = self.build(initial)

    @staticmethod
    def build(a: int) -> int:
        return a + 10


print(Factory(3, True).result)
print(Child(3, True).result)
print(Child(3, False).result)
print(Holder(3).result)
try:
    Child(-1, True)
except ValueError:
    print("caught")
