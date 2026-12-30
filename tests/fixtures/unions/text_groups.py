from enum import Enum
from typing import Sequence


class Marker(Enum):
    NONE = "none"
    END = "end"


def choose(missing: bool) -> str | Marker:
    if missing:
        return Marker.NONE
    return "here"


def build() -> Sequence[str | Sequence[str | Marker] | Marker]:
    words: list[str | Marker] = ["α", Marker.END]
    result: list[str | tuple[str | Marker, ...] | Marker] = []
    result.append(choose(True))
    result.append(choose(False))
    result.append(tuple(words))
    words[0] = "changed"
    return tuple(result)


def widen(values: list[str]) -> tuple[str | Marker, ...]:
    return tuple(values)


def materialize() -> Sequence[Marker | Sequence[Marker | str] | str]:
    inner: list[Marker | str] = [Marker.NONE]
    grouped: list[Marker | Sequence[Marker | str] | str] = [inner, Marker.END]
    inner.append("new")
    return grouped


print(widen(["a", "b"]))
print(materialize())
row = build()
print(len(row), row[0], row[2])
print(row)
