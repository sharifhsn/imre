from typing import Any


def show(value: type[Any] | None) -> None:
    print(f"({value}) {value!r} {value!s}")


def groups(items: Any) -> None:
    print(f"{tuple(map(type, items))}")


show(None)
show(int)
show(str)
groups((32, "a", 7.0))
groups([])
