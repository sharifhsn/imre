from typing import Any


def same(x: type[Any] | None, y: type[Any] | None) -> None:
    print(x is y, y is not x, x is str, int is y)


same(None, None)
same(int, None)
same(int, int)
same(str, int)
