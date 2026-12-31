"""Mixed extrema preserve the first equal operand and integer precision."""


def show(values: list[int | float]) -> None:
    low = min(values)
    high = max(values)
    print(isinstance(low, int), isinstance(high, float), +low, -high)
    print("%s %.1f" % (low, high))


show([1.0, 1, 0.0, 0])
show([9007199254740993, 9007199254740992.0])
show([0, 0.0])
show([-0.0, 0])
