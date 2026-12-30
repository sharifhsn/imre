from typing import Any, Generic, TypeVar

T = TypeVar("T")
U = TypeVar("U")


class Converter:
    def convert(self, value: T, flag: bool = False) -> T:
        if flag:
            print("tag")
        return value


class Derived(Converter):
    pass


class Container:
    def keep(self, item: T) -> T:
        return item


class Root(Generic[U]):
    def transform(self, value: U) -> U:
        return value


class Override(Root[Any]):
    def transform(self, value: T) -> T:
        return value


class Pair:
    def select(self, first: T, second: T, reverse: bool) -> T:
        if reverse:
            return second
        return first


print(Derived().convert("abc", True).upper())
items = [1, 2]
result = Container().keep(items)
result.append(3)
print(items, result is items)
print(Override().transform(40) + 2)
print(Pair().select(1, 2, True), Pair().select(3, 4, False))
