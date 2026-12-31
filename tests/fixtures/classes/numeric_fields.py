"""Read an augmented numeric field before the right operand can mutate it."""


class Counter:
    def __init__(self, value: int | float):
        self.value = value


def select(counter: Counter) -> Counter:
    print("target")
    return counter


def adjust(counter: Counter) -> float:
    print("old", counter.value)
    counter.value = 200
    return 1.5


def fail() -> int:
    raise ValueError("missing")


def change(counter: Counter):
    counter.value += 3
    print(counter.value, isinstance(counter.value, int))
    select(counter).value += adjust(counter)
    print(counter.value, isinstance(counter.value, float))
    try:
        select(counter).value *= fail()
    except ValueError:
        print(counter.value)


change(Counter(7))
change(Counter(12.25))
change(Counter(1 << 89))
