from collections.abc import Iterator


def guarded(name: str, limit: int) -> Iterator[int]:
    print("start", name)
    try:
        for index in range(limit):
            yield index
        print("exhausted", name)
    finally:
        print("cleanup", name)


def nested(name: str) -> Iterator[int]:
    try:
        try:
            yield 1
            yield 2
        finally:
            print("inner cleanup", name)
        yield 3
    finally:
        print("outer cleanup", name)


def relay(name: str) -> Iterator[int]:
    try:
        yield from guarded(name + "/source", 3)
    finally:
        print("relay cleanup", name)


def handled(values: list[int]) -> Iterator[int]:
    for value in values:
        try:
            yield 10 // value
        except ZeroDivisionError:
            print("not reached: the consumer's error is not thrown in")
        finally:
            print("after", value)


def recovering(values: list[int]) -> Iterator[int]:
    for value in values:
        try:
            result = 10 // value
        except ZeroDivisionError:
            yield -1
            continue
        yield result


def partial() -> None:
    generator = guarded("partial", 5)
    print(next(generator))
    print("leaving")


def unstarted() -> None:
    generator = guarded("unstarted", 5)
    print("never pulled", generator is generator)


def main() -> None:
    for value in guarded("full", 2):
        print(value)
    for value in guarded("broken", 5):
        print(value)
        if value == 1:
            break
    print("after break")
    partial()
    print("after partial")
    unstarted()
    print("after unstarted")
    for value in nested("a"):
        print(value)
    for value in nested("b"):
        print(value)
        break
    print("after nested")
    for value in relay("r"):
        if value == 1:
            break
    print("after relay")
    print(list(handled([5, 2])))
    print(list(recovering([5, 0, 2])))
    first = guarded("first", 3)
    second = guarded("second", 3)
    print(next(first), next(second))
    first = second
    print("rebound")
    print(next(first))
    closing = guarded("closing", 3)
    print(next(closing))
    closing.close()
    print("closed", next(closing, -1))
    closing.close()
    fresh = guarded("fresh", 3)
    fresh.close()
    print("never started", list(fresh))
    inner = nested("explicit")
    print(next(inner))
    inner.close()
    print("nested closed")


main()
print("end")
