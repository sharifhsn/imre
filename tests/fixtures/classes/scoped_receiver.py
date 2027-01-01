"""Attribute updates keep the receiver chosen before evaluating the operand."""


class Counter:
    total: int

    def set(self, value: int) -> None:
        self.total = value

    def tick(self, step: int) -> None:
        self.total += step


def change(target: Counter) -> int:
    target.set(-777)
    return 3


def abort(target: Counter) -> int:
    target.set(17)
    raise ValueError("interrupted")


def shift(counter: Counter, other: Counter) -> None:
    counter.total += change(counter)
    print(counter.total)
    first = counter
    counter.total += (counter := other).total
    print(first.total, other.total, counter is other)
    try:
        counter.total += abort(counter)
    except ValueError as exc:
        print(str(exc), counter.total)


def run() -> None:
    left = Counter()
    right = Counter()
    try:
        left.tick(1)
    except AttributeError as exc:
        print(str(exc))
    left.set(1 << 101)
    right.set(9)
    for item in [left, right, left]:
        item.tick(2)
        item.total -= 1
    shift(left, right)


run()
