"""An Any application does not manufacture a new runtime class."""

from typing import Any, Generic, TypeVar


T = TypeVar("T")
U = TypeVar("U", default=Any)


class Value(Generic[T, U]):
    n: int

    def __init__(self, n: int) -> None:
        self.n = n

    def get(self) -> int:
        return self.n


class Consumer:
    item: Value[Any]

    def __init__(self, item: Value[Any, Any]) -> None:
        self.item = item

    def read(self) -> int:
        return self.item.get()


def run() -> None:
    data = Value(2)
    holder = Consumer(data)
    print(holder.read(), isinstance(holder.item, Value))
    data.n = 42
    print(holder.read())


run()
