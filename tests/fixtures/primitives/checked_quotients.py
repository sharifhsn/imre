"""Pending division errors cross a call, a handler and integer ownership changes."""


def divide(x: int, y: int) -> int:
    return x // y


def modulus(x: int, y: int) -> int:
    return x % y


def check(x: int, y: int) -> None:
    keep = x + (1 << 93)
    try:
        a = keep + divide(x, y)
    except ZeroDivisionError:
        print("quotient", keep, x // -1)
    else:
        print(a, x // y)
    try:
        b = (keep + 9) - modulus(x, y)
    except ZeroDivisionError:
        print("modulus", keep, x % -3)
    else:
        print(b, x % y)
    print(keep)


huge = (1 << 103) + 7
for left in [-(1 << 62), -1, 0, 1, (1 << 62) - 1, huge, -huge]:
    for right in [-huge, -4, -1, 0, 1, 4, huge]:
        check(left, right)
