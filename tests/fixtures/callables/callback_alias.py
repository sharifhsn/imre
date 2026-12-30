from collections.abc import Callable as C
from typing import Any as Data

Callback = C[..., Data]


def greet(x: str) -> str:
    return "hello " + x


def hello(f: Callback) -> str:
    fn: C[[str], str] = f
    return fn("world")


print(hello(greet))
