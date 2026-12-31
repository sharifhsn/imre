from typing import Callable


def add(x: int, n: int = 3) -> int:
    return x + n


def multiply(x: int, n: int = 5) -> int:
    return x * n


def negate(x: int) -> int:
    return -x


def invoke(f: Callable[[int], int], x: int) -> int:
    return f(x)


def compare(first: Callable[[int], int], second: Callable[[int], int]) -> None:
    print(first is second, first(4), second(4))


def repeated(f: Callable[[int], int]) -> None:
    print(f is add, f is negate, invoke(f, 7))


print(invoke(add, 10), invoke(multiply, 10), invoke(negate, 10))
compare(add, add)
compare(add, multiply)
compare(add, negate)
repeated(add)
repeated(negate)
print(add(10, 5), multiply(10, 2))
