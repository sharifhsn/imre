"""Module integer bounds account for all callback and branch writes."""

SMALL, STEP = 5, 12
current = 1
counter = 2


def set_bounded(x: int) -> None:
    global current
    if x:
        current = 77
    else:
        current = 0


def increment(step: int) -> None:
    global counter
    counter += step


def report() -> None:
    print(current, current + SMALL, counter, counter * STEP, current < SMALL)


report()
set_bounded(0)
increment(1 << 127)
report()
set_bounded(1)
increment(-1 << 130)
report()
