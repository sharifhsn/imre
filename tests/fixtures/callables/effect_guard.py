from typing import Callable


def increment(value: int) -> int:
    return value + 1


def make() -> Callable[[int], int]:
    print("once")
    return increment


def consume(factory: Callable[[int], int], n: int) -> int:
    if not callable(factory):
        raise TypeError(f"{factory=!r} is not callable.")
    return factory(n)


if not callable(make()):
    print("unreachable")
print(consume(increment, 4))


def probe() -> bool:
    print("unexpected")
    return True


def install(lines: list[str], other: str | None) -> int:
    if (isinstance(lines, (str, bytes)) or callable(lines)) and probe():
        other, lines = lines, other
    print(other)
    return len(lines)


print(install(["a", "b"], None))


def observed(flag: bool) -> bool:
    print("observed", flag)
    return flag


def guard(flag: bool) -> None:
    if observed(flag) and callable([1]):
        print("unexpected")
    if observed(flag) or not callable(3):
        print("true")


guard(False)
guard(True)
