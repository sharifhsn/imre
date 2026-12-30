from typing import Callable, Mapping


def add(n: int, delta: int = 7) -> int:
    return n + delta


def subtract(n: int) -> int:
    return n - 1


def run() -> None:
    owner: dict[str, Callable[[int], int]] = {"a": add}
    view: Mapping[str, Callable[[int], int]] = owner
    def change() -> int:
        owner["a"] = subtract
        return 10
    print(view["a"](change()))
    print(view["a"](10))


run()
