"""Capturing local functions passed as callbacks own copies of their captures."""

from typing import Callable


def scaled(values: list[int], factor: int) -> list[int]:
    def scale(value: int) -> int:
        return value * factor

    return list(map(scale, values))


def total(values: list[int], offset: int) -> int:
    def add(value: int) -> int:
        return value + offset

    return sum(map(add, values))


def counter(start: int, step: int) -> Callable[[], int]:
    state = [start]

    def advance() -> int:
        state[0] += step
        return state[0]

    return advance


def compose(first: Callable[[int], int], second: Callable[[int], int]) -> Callable[[int], int]:
    def both(value: int) -> int:
        return second(first(value))

    return both


def labelled(prefix: str, count: int) -> Callable[[str], str]:
    width = count * 2

    def render(text: str) -> str:
        return prefix + "." * (width - len(text)) + text

    return render


def double(value: int) -> int:
    return value * 2


def fail(value: int) -> int:
    raise KeyError(value)


def main() -> None:
    print(scaled([1, 2, 3], 4), total([1, 2, 3], 10), total([], 5))
    tick = counter(10, 5)
    other = counter(0, 1)
    print(tick(), tick(), other(), tick(), other())
    chain = compose(double, compose(double, double))
    print(chain(3), compose(chain, chain)(1))
    render = labelled("> ", 3)
    print(render("a"), render("abc"))
    try:
        compose(double, fail)(4)
    except KeyError as error:
        print("KeyError:", error)


main()
