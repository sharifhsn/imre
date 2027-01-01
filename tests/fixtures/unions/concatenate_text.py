"""Only the selected pair is concatenated. Both operands run first."""


def mark(name: str, text: str | bytes) -> str | bytes:
    print(name)
    return text


def combine(a: str | bytes, b: str | bytes) -> str | bytes:
    return mark("left", a) + mark("right", b)


def pair(a: str | bytes, b: str | bytes) -> None:
    try:
        print(combine(a, b))
    except TypeError as exc:
        print(str(exc))
    try:
        print("[" + a + "]")
    except TypeError as exc:
        print(str(exc))
    try:
        print(b + b"!")
    except TypeError as exc:
        print(str(exc))


pair("α", "!")
pair(b"1", b"\xfe")
pair("a", b"b")
pair(b"c", "d")
