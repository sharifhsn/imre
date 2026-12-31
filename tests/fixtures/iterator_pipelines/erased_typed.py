from typing import Any, Iterator


def convert(value: Any) -> Iterator[Any]:
    return iter(value)


for item in convert([1, 3, 8]):
    print(repr(item))
