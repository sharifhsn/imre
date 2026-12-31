from typing import Sequence


def first(hint: str | Sequence[str] | None) -> str | None:
    if hint is None or isinstance(hint, str):
        return hint
    return " / ".join(hint)


def second(value: str | int | None) -> int | None:
    if not (value is not None and not isinstance(value, int)):
        return value
    return len(value)


def third(value: str | Sequence[str] | None) -> str | None:
    if value is not None and (isinstance(value, list) or isinstance(value, tuple)):
        return "other"
    return value


def integer(v: str | int | None) -> int:
    n = second(v)
    if n is None:
        return -1
    return n


print(repr(first(None)), repr(first("hello")), repr(first(["ab", "cd"])))
print(integer(None), integer("abc"), integer(-22), integer(10**60))
print(
    repr(third(None)),
    repr(third("hello")),
    repr(third(["a", "b"])),
    repr(third(("x", "y"))),
)
