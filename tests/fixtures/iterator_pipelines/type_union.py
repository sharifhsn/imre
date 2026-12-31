from typing import Any


def describe(value: Any) -> type[Any] | tuple[type[Any], ...] | None:
    if value is None:
        return None
    if isinstance(value, (tuple, list)):
        return tuple(map(type, value))
    return type(value)


print(describe(None))
print(describe(4))
print(describe("x"))
print(describe([]))
print(describe([1, 2]))
print(describe((1, "x")))
