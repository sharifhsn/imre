from typing import Callable


def show(n: int) -> None:
    print(n)


def run(fn: Callable[[int], None] | None) -> None:
    try:
        fn(42)
    except TypeError as exc:
        print(str(exc))


run(show)
run(None)
