from collections.abc import Callable, Iterator


def adder(extra: int) -> Callable[[int], Iterator[int]]:
    def stream(n: int) -> Iterator[int]:
        yield extra
        yield n + extra

    return stream


def run() -> None:
    first = adder(9)
    second = adder(12)
    left = first(2)
    right = second(5)
    print(next(left), next(right), next(left), next(right))


run()
