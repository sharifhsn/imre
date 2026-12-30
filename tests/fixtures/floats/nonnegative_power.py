"""A fractional power of a sum of squares always has a real result."""


def evaluate(x: float, y: float) -> None:
    print((x * x + y * y) ** 0.5)
    try:
        print((x * x + y * y) ** -1.5)
    except ZeroDivisionError as err:
        print("zero", str(err))
    except OverflowError as err:
        print("overflow", str(err))


evaluate(3.0, -4.0)
evaluate(0.0, -0.0)
evaluate(1.0e-150, 0.0)
evaluate(1.0e300, 1.0)
evaluate(float("nan"), 1.0)
print(pow(4.0, 0.5), 2.0**2.5)
