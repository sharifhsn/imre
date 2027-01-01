import re


def show(value: str | bytes | re.Pattern | None) -> None:
    print(f"pattern={value!r}")
    print(str(value or ""), f"{value}")


def render(source: str) -> None:
    pattern = re.compile(source)
    print(repr(pattern), str(pattern), f"{pattern}")
    print([pattern, pattern])


def flagged(pattern: re.Pattern[str]) -> None:
    print(f"{pattern!r}", repr(pattern))


show(None)
show("a")
show(b"b")
show(re.compile("a+"))
show(re.compile(b"x\xff", re.MULTILINE))
flagged(re.compile("ab", re.ASCII | re.MULTILINE | re.IGNORECASE | re.DOTALL))
flagged(re.compile("(?x) abc"))
render("x'\n")
render("αβ" * 110)
