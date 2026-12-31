import sys


def exercise(n: int) -> None:
    try:
        print(() * n)
    except OverflowError as exc:
        print(str(exc))
    try:
        print(n * (1, 2, "é"))
    except OverflowError as exc:
        print(str(exc))
    except MemoryError:
        print("memory")


for n in [1 << 100, -(1 << 100), sys.maxsize, -sys.maxsize, -sys.maxsize - 1, 3, 0]:
    exercise(n)


def fail() -> int:
    print("fail")
    raise ValueError("count")


def operand() -> tuple[int, ...]:
    print("operand")
    return (1, 2)


def check() -> None:
    try:
        print(fail() * operand())
    except ValueError as error:
        print(str(error))
    try:
        print(operand() * fail())
    except ValueError as error:
        print(str(error))


check()
