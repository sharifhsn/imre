"""Keep the selected owner when a sequence element has its own union."""

from collections.abc import Iterable


class Part:
    def __init__(self, text: str):
        self.text = text


def join(values: str | Iterable[Part | str] = "") -> str:
    if isinstance(values, str):
        return values
    out = ""
    for item in values:
        if isinstance(item, str):
            out += item
        else:
            out += item.text
    return out


def push(values: list[int] | str | bytes) -> None:
    if isinstance(values, str):
        print("text", values)
    elif isinstance(values, bytes):
        print("bytes", values)
    else:
        print("list", bool(values))
        values.append(3)


parts: list[Part | str] = [Part("foo"), "-", Part("bar")]
print(join(), join("total"), join(parts))
numbers: list[int] = []
push(numbers)
push(numbers)
push("abc")
push(b"bytes")
print(numbers)

def widen(values: list[int] | None) -> str | list[int] | None:
    return values


def narrow(values: str | list[int] | None) -> list[int] | None:
    if isinstance(values, str):
        return None
    return values


live = narrow(widen(numbers))
if live is not None:
    live.append(2**90)
print(narrow(widen(None)) is None, narrow("") is None, numbers)
