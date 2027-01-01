from typing import Literal


def label(value: str | Literal[False] | None) -> str:
    if not value:
        return "absent"
    if "\x00" in value:
        return "invalid"
    return value.upper()


def named(value: Literal[False] | str) -> str:
    if bool(value):
        return value.lower()
    return "empty"


def inverse(value: str | Literal[True]) -> int:
    if value:
        return -1
    return len(value)


print(label(None), label(False), label(""), label("ok"), label("a\x00b"))
print(named("YES"), named(""), named(False))
print(inverse(""), inverse("text"), inverse(True))
