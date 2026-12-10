"""Functions, bound methods and closures stored in lists, dicts and tuples."""

from typing import Callable


class Counter:
    def __init__(self, step: int) -> None:
        self.step = step
        self.total = 0

    def bump(self, amount: int) -> int:
        self.total += amount * self.step
        return self.total


def offset(by: int) -> Callable[[int], int]:
    def add(value: int) -> int:
        return value + by

    return add


def square(value: int) -> int:
    return value * value


def fail(value: int) -> int:
    raise ValueError(f"stage rejected {value}")


def one() -> int:
    return 1


def two() -> int:
    return 2


def total(callbacks: list[Callable[[], int]]) -> int:
    result = 0
    for callback in callbacks:
        result += callback()
    return result


def unused(table: dict[str, Callable[[], int]], key: str) -> int:
    return table[key]()


def pick(flag: bool) -> Callable[[], int]:
    return one if flag else two


def run(stages: list[Callable[[int], int]], value: int) -> int:
    for stage in stages:
        value = stage(value)
    return value


def main() -> None:
    counter = Counter(2)
    stages: list[Callable[[int], int]] = [square, counter.bump, offset(5), lambda v: v - 1]
    table: dict[str, Callable[[int], int]] = {"square": square, "bump": counter.bump}
    table["offset"] = offset(100)
    pair: tuple[Callable[[int], int], Callable[[int], int]] = (square, offset(1))
    for stage in stages:
        print(stage(3))
    print([table[name](2) for name in sorted(table)], counter.total)
    print(pair[0](4), pair[1](4), len(stages), run(stages, 2), counter.total)
    found = table.get("missing")
    print(found is None, "square" in table, len(table))
    stages.append(fail)
    try:
        run(stages, 1)
    except ValueError as error:
        print("raised:", error, counter.total)

    callbacks: list[Callable[[], int]] = []
    print(total(callbacks), len(callbacks), bool(callbacks))
    callbacks.append(one)
    callbacks.extend([two, one])
    copied = list(callbacks)
    copied.pop()
    print(total(callbacks), total(copied), len(copied))
    first = callbacks[0]
    print(first(), callbacks[-1](), pick(True)(), pick(False)())
    nested: dict[str, list[Callable[[], int]]] = {"a": [one], "b": []}
    nested["b"].append(two)
    nested.setdefault("c", []).append(pick(False))
    print({key: total(value) for key, value in nested.items()})
    maybe: Callable[[], int] | None = None
    print(maybe is None)
    maybe = two
    if maybe is not None:
        print(maybe())
    callbacks.clear()
    print(total(callbacks))
    try:
        table["missing"](1)
    except KeyError as error:
        print("missing:", error)


main()
