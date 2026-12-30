import math


def record(x: float, events: list[float]) -> float:
    events.append(x)
    return x


def change(values: list[float]) -> float:
    values.clear()
    values.append(-4.5)
    return -15.0


def show(value: float) -> None:
    print(value, math.copysign(1.0, value))


# Equality and unordered comparisons must keep the first winning operand.
samples = [math.nan, -math.nan, -math.inf, -1.0, -0.0, 0.0, 1.0, math.inf]
for a in samples:
    for b in samples:
        show(min(a, b))
        show(max(a, b))
        show(min([a, b]))
        show(max((a, b)))
        for c in samples:
            show(min(a, b, c))
            show(max(a, b, c))
            show(min(x for x in [a, b, c]))
            show(max(x for x in [a, b, c]))


events: list[float] = []
show(min(record(2.5, events), record(-0.0, events), record(0.0, events)))
show(max(record(x, events) for x in [math.nan, 1.0, math.inf]))
for event in events:
    show(event)

try:
    max(record(1.0, events), 1.0 / record(0.0, events), record(9.0, events))
except ZeroDivisionError:
    print(len(events), events[-1])

show(min(float(i) for i in range(2)))
show(max([float(i) / 2 for i in range(3)]))
empty: list[float] = []
try:
    min(empty)
except ValueError as error:
    print(str(error))
try:
    max(float(i) for i in range(0))
except ValueError as error:
    print(str(error))
show(max(empty, default=-0.0))
show(min(empty, default=change(empty)))
show(max(empty, default=math.inf))
