"""An int is accepted where a union of built-in types declares float, and stays
an int: `isinstance(value, float)` is false for it, as in CPython."""


def scale(value: float | str) -> str:
    if isinstance(value, str):
        return "str " + value
    if isinstance(value, float):
        return "float " + str(value * 2)
    return "int " + str(value + 1)


def half(value: float | None) -> str:
    if value is None:
        return "none"
    return str(value / 2)


def show(value: float | str | bytes) -> str:
    return str(value)


class Timeout:
    def __init__(self, total: float | str) -> None:
        self.total: float | str = total

    def text(self) -> str:
        return str(self.total)


def main() -> None:
    print(scale(3), scale(2.5), scale("x"), scale(True))
    print(half(3.0), half(None))
    print(show(1), show(1.0), show("s"), show(b"b"))
    print(Timeout(5).text(), Timeout(0.5).text(), Timeout("x").text())
    whole = 7
    print(scale(whole), show(whole * 2))


main()
