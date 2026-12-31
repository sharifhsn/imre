from typing import Any


def inspect(items: Any) -> None:
    if isinstance(items, (tuple, list)):
        item = items[0]
        print(type(item), item)


inspect([1, 2])
inspect([("abc", 1)])
inspect(["text"])
inspect(("a", 2))
