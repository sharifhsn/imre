from collections.abc import Callable, Iterator
from functools import wraps

Stream = Callable[[int], Iterator[int]]


def numbers(x: int) -> Iterator[int]:
    print("start", x)
    yield x
    if x == 0:
        raise ValueError("after yielding")
    print("resume", x)
    yield x + 1


def decorate(fn: Stream) -> Stream:
    @wraps(fn)
    def step(n: int) -> Iterator[int]:
        for item in fn(n):
            yield 2 * item

    return step


def run() -> None:
    factory = decorate(numbers)
    left = factory(3)
    right = factory(4)
    print("ready")
    print(next(left))
    print(next(right))
    print(next(left))
    print(next(left, -1))
    try:
        for item in factory(0):
            print(item)
    except ValueError as error:
        print("caught", str(error))
    for item in factory(11):
        print(item)
        break
    print("done")


run()
