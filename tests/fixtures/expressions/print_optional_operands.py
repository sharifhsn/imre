"""print() of several operands where some are `T | None` or instances, and f-strings of optional scalars."""


class Point:
    def __init__(self, x: int) -> None:
        self.x = x

    def __str__(self) -> str:
        return f"Point({self.x})"


def pick(flag: bool) -> str | None:
    return "x" if flag else None


def nearest(flag: bool) -> Point | None:
    return Point(7) if flag else None


def show(flag: bool) -> None:
    a: str | None = pick(flag)
    b: float | None = 1.5 if flag else None
    c: bool | None = True if flag else None
    d: int | None = 3 if flag else None
    print(a, b)
    print(1, a, c, d)
    print("p", Point(1), a, 2.5, True, None)
    print(nearest(flag), d, Point(2))
    print(f"{b} {c} {d} {a}")
    print(f"[{b}]", f"<{c}>", a)


def main() -> None:
    show(True)
    show(False)
    print(Point(3), Point(4))


main()
