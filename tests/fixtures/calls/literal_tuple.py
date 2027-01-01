from typing import Literal


def read(item: tuple[str, int] | None) -> int:
    if item is None:
        return -1
    return len(item[0]) + item[1]


def forward(item: tuple[Literal["a", "rc"], int] | None) -> int:
    return read(item)


def direct(item: tuple[Literal["a", "rc"], int]) -> int:
    return read(item)


print(forward(None))
print(forward(("a", 12)))
print(direct(("rc", 14)))


def number(item: tuple[str, Literal[1, 2]]) -> int:
    return item[1]


print(number(("init", 2)))
