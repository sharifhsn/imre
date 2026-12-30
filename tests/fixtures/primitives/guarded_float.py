from math import cos, sin, sqrt


def evaluate(value: float, scale: float) -> None:
    try:
        print(sin(value), cos(value), sqrt(value), value / scale)
    except ValueError as error:
        print("domain", str(error))
    except ZeroDivisionError as error:
        print("division", str(error))


def cast(n: int) -> None:
    try:
        print(float(n), n + 0.0)
    except OverflowError as error:
        print("overflow", str(error))


for x in [0.0, -0.0, 4.0, -3.0, float("inf"), float("-inf"), float("nan")]:
    evaluate(x, 2.0)
evaluate(1.0, -0.0)
evaluate(1.0, 0.0)
evaluate(1.0, float("nan"))
for n in [0, -1, (1 << 53) + 1, -(1 << 62), (1 << 62) - 1, 1 << 83, 1 << 1200]:
    cast(n)
