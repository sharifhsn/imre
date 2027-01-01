"""Convert only the selected scalar, preserving exact large integers."""
from typing import Any, cast


def seen(x: int | float | None) -> int | float | None:
    print("input")
    return x


def show(x: int | float | None) -> None:
    try:
        print(int(cast("Any", seen(x))))
    except (TypeError, ValueError) as e:
        print(str(e))
    try:
        print(float(cast("Any", seen(x))) == 11.0)
    except (TypeError, ValueError) as e:
        print(str(e))


def parse(text: str | None) -> int:
    return int(cast("Any", text)) if text else 0


show(9007199254740993)
show(-11.75)

show(None)


def text(x: str | bytes | None) -> None:
    try:
        print(int(cast("Any", x)))
    except (TypeError, ValueError) as e:
        print(str(e))
    try:
        print(float(cast("Any", x)) == 11.0)
    except (TypeError, ValueError) as e:
        print(str(e))


text(" 11 ")
text(b"-3")
text("x")
text(None)
print(parse(None), parse("21"), parse(""))
