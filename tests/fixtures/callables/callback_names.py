import typing as t


AnyCallback = t.Callable[..., t.Any]


def increment(x: int) -> int:
    return x + 1


def double(x: int) -> int:
    return 2 * x


def apply(name: str | AnyCallback | None = None) -> int:
    if callable(name):
        fn: t.Callable[[int], int] = name
        return fn(7)
    if name is None:
        return -1
    return len(name)


def copy(target: AnyCallback | str) -> str | AnyCallback:
    return target


def check(target: AnyCallback | None) -> None:
    print(callable(target), bool(target))


def run() -> None:
    print(apply(), apply(None), apply("Åsa"), apply(""))
    print(apply(increment), apply(double))
    print(apply(copy(increment)), apply(copy("word")))
    check(None)
    check(double)


run()
