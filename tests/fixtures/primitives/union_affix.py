"""Capture the receiver before dispatching an independently chosen affix."""


def value(data: str | bytes, marker: str) -> str | bytes:
    print(marker)
    return data


def probe(data: str | bytes, part: str | bytes) -> None:
    try:
        print(value(data, "receiver").startswith(value(part, "prefix")))
    except TypeError as exc:
        print(str(exc))
    try:
        print(value(data, "receiver").endswith(value(part, "suffix")))
    except TypeError as exc:
        print(str(exc))


def fixed(part: str | bytes) -> None:
    try:
        print(value("a", "left").startswith("a"), "abc".endswith(value(part, "right")))
    except TypeError as exc:
        print(str(exc))
    try:
        print(b"abc".startswith(part))
    except TypeError as exc:
        print(str(exc))


probe("λx", "λ")
probe(b"\xffab", b"ab")
probe("", b"")
probe(b"", "")
fixed("c")
fixed(b"a")
