from collections.abc import Callable, Mapping


def one() -> int:
    return 1


def plus(n: int = 3) -> int:
    return n + 10


def fill(which: bool) -> Callable[[], int]:
    if which:
        return one
    return plus


def apply(view: Mapping[int, Callable[[], int]], key: int) -> int:
    f = view.get(key)
    if f is None:
        return -1
    return f()


def run(which: bool) -> None:
    initial: dict[int, Callable[[], int]] = {1: fill(which)}
    initial[2] = fill(not which)
    print(apply(initial, 1), apply(initial, 2), apply(initial, 3))


run(False)
run(True)
