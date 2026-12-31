from typing import Any


def classes(items: Any) -> tuple[type[Any], ...]:
    return tuple(map(type, items))


print(classes((2, -1, None, "abc", b"hello")))
print(classes(["One", "Two", "Three"]))
print(classes((1,)))
