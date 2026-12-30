from collections.abc import Iterable, Iterator
from typing import Any, TypeVar

T = TypeVar("T")


def checked(value: Iterable[T]) -> Iterator[T]:
    print("checking")
    return iter(value)


def use(value: Any) -> None:
    try:
        current = checked(value)
        print("ready")
        for item in current:
            print(repr(item))
    except TypeError as exc:
        print(str(exc))


use(None)
use(4)
use("abc")
use((False, -1, None))
use([1, 6, 3])
