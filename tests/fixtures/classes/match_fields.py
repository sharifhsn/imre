from dataclasses import dataclass
import re


@dataclass
class Hit:
    __slots__ = ("match",)
    match: re.Match


@dataclass
class OptionalHit:
    match: re.Match[str] | None


def run() -> None:
    first = re.search("x+", "axxb")
    second = re.search("x+", "axxb")
    binary = re.search(b"x+", b"axxb")
    if first is None or second is None or binary is None:
        raise ValueError("expected matches")
    a = Hit(first)
    b = Hit(second)
    c = Hit(binary)
    print(a)
    print(b)
    print(c)
    print(a == Hit(first), a == b, a == c)
    print(c == Hit(binary), c == Hit(first))
    print(OptionalHit(None))
    print(OptionalHit(first))
    print(OptionalHit(first) == OptionalHit(first))
    print(OptionalHit(first) == OptionalHit(second))


run()
