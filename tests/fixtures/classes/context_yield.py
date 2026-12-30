from collections.abc import Generator, Iterator
from contextlib import contextmanager


@contextmanager
def label(name: str) -> Iterator[str]:
    print("enter", name)
    try:
        yield name + "!"
    finally:
        print("leave", name)


@contextmanager
def number(n: int) -> Generator[int, None, None]:
    if n == 0:
        yield 0
        return
    try:
        yield 1234567890123456789012345 + n
    except ValueError:
        print("failed")
        raise
    finally:
        print("finally", n)


def value() -> int:
    with number(3) as result:
        return result


def main() -> None:
    with label("a") as a, label(a) as b:
        print(a, b)
    with label("unused"):
        print(value())
    with number(0) as zero:
        print(zero)
    try:
        with number(7) as answer:
            print(answer)
            raise ValueError("body")
    except ValueError as exc:
        print(str(exc))
    again = label("one time")
    with again as first:
        print(first)
    try:
        with again:
            print("unexpected")
    except AttributeError:
        print("already used")


main()
